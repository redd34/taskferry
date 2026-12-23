// lol_html (through Taskferry) against AngleSharp and HtmlAgilityPack: same input, same mutation,
// serialized back to a stream. See ../README.md.
//
//   dotnet run -c Release -- check            outputs are semantically equivalent
//   dotnet run -c Release -- bench <page>..   throughput, allocation, first byte, peak RSS
//
// `bench` starts one process per (page, task, contender) for timing and another for peak RSS.
using System.Diagnostics;
using System.Globalization;
using System.Text;
using System.Text.RegularExpressions;
using AngleSharp.Html;
using AngleSharp.Html.Parser;
using HtmlAgilityPack;
using LolHtml;

CultureInfo.DefaultThreadCurrentCulture = CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;
string[] contenders = ["taskferry", "anglesharp", "agilitypack"];
string[] tasks = ["static", "func", "script"];
string corpus = Path.Combine(FindSampleDir(), "bench", "corpus");

switch (args.FirstOrDefault())
{
    case "check":
        return await Check();
    case "bench":
        Orchestrate(args.Length > 1 ? args[1..] : ["tiny", "py", "stub", "big", "html52"]);
        return 0;
    case "time":
        await Time(Load(args[3]), Rewriter(args[1], args[2]));
        return 0;
    case "memory": // peak RSS is read from outside, by /usr/bin/time
        byte[] page = Load(args[3]);
        if (args[1] != "baseline")
        {
            var rewrite = Rewriter(args[1], args[2]);
            for (int i = 0; i < 10; i++)
                await rewrite(new ChunkedSource(page), new Sink());
        }
        return 0;
    default:
        Console.Error.WriteLine("usage: check | bench [page..]");
        return 1;
}

// "tiny" is built in: a small fragment-sized page, where per-document setup cost dominates.
byte[] Load(string name) => name == "tiny"
    ? "<html><head><title>t</title></head><body><p>Hi <a href=\"/a\">a</a> <img src=\"b.png\"></p></body></html>"u8.ToArray()
    : File.ReadAllBytes(Path.Combine(corpus, name + ".html"));

// ---- The three contenders: the same three tasks, source stream to destination stream. ----

static Func<Stream, Stream, Task> Rewriter(string contender, string task)
{
    // The .NET delegate of the "func" task, shared by all three.
    Func<string, string> proxy = static url => "https://proxy.example/?u=" + url;
    const string Script = "/analytics.js";

    switch (contender)
    {
        case "taskferry":
        {
            var rules = HtmlRules.Create(); // lives as long as the process
            if (task == "static")
            {
                rules.SetAttribute("img", "loading", "lazy");
                rules.SetAttribute("a[href]", "rel", "nofollow");
            }
            else if (task == "func")
            {
                rules.RewriteAttribute("a[href]", "href", proxy);
                rules.RewriteAttribute("img[src]", "src", proxy);
            }
            else
            {
                rules.Append("head", $"<script src=\"{Script}\" defer></script>");
            }
            return (source, destination) => rules.RewriteAsync(source, destination);
        }
        case "anglesharp":
        {
            var parser = new HtmlParser();
            return (source, destination) =>
            {
                using var document = parser.ParseDocument(source);
                if (task == "static")
                {
                    foreach (var img in document.QuerySelectorAll("img"))
                        img.SetAttribute("loading", "lazy");
                    foreach (var a in document.QuerySelectorAll("a[href]"))
                        a.SetAttribute("rel", "nofollow");
                }
                else if (task == "func")
                {
                    foreach (var a in document.QuerySelectorAll("a[href]"))
                        a.SetAttribute("href", proxy(a.GetAttribute("href")!));
                    foreach (var img in document.QuerySelectorAll("img[src]"))
                        img.SetAttribute("src", proxy(img.GetAttribute("src")!));
                }
                else
                {
                    var script = document.CreateElement("script");
                    script.SetAttribute("src", Script);
                    script.SetAttribute("defer", "");
                    document.Head!.AppendChild(script);
                }
                using var writer = new StreamWriter(destination, leaveOpen: true);
                document.ToHtml(writer, HtmlMarkupFormatter.Instance);
                return Task.CompletedTask;
            };
        }
        case "agilitypack":
            return (source, destination) =>
            {
                // OptionCheckSyntax is on by default and makes loading html52 take 33 s; off is 0.7 s.
                var document = new HtmlDocument { OptionCheckSyntax = false };
                document.Load(source, Encoding.UTF8);
                var root = document.DocumentNode;
                if (task == "static")
                {
                    foreach (var img in Select(root, "//img"))
                        img.SetAttributeValue("loading", "lazy");
                    foreach (var a in Select(root, "//a[@href]"))
                        a.SetAttributeValue("rel", "nofollow");
                }
                else if (task == "func")
                {
                    foreach (var a in Select(root, "//a[@href]"))
                        a.Attributes["href"]!.Value = proxy(a.Attributes["href"]!.Value!);
                    foreach (var img in Select(root, "//img[@src]"))
                        img.Attributes["src"]!.Value = proxy(img.Attributes["src"]!.Value!);
                }
                else
                {
                    var script = document.CreateElement("script");
                    script.SetAttributeValue("src", Script);
                    script.SetAttributeValue("defer", "");
                    root.SelectSingleNode("//head")!.AppendChild(script);
                }
                document.Save(destination, Encoding.UTF8);
                return Task.CompletedTask;
            };
        default:
            throw new ArgumentException(contender);
    }
}

// XPath is HtmlAgilityPack's fastest query here; it returns null for no match.
static IEnumerable<HtmlNode> Select(HtmlNode root, string xpath) =>
    (IEnumerable<HtmlNode>?)root.SelectNodes(xpath) ?? [];

// ---- Timing (child process). ----

static async Task Time(byte[] page, Func<Stream, Stream, Task> rewrite)
{
    var warmup = Stopwatch.StartNew();
    for (int i = 0; i < 3 || warmup.Elapsed.TotalSeconds < 1.5; i++)
        await rewrite(new ChunkedSource(page), new Sink());

    var firstByte = new List<double>(100_000);
    long allocated = GC.GetTotalAllocatedBytes(precise: true);
    var total = Stopwatch.StartNew();
    int ops = 0;
    while (ops < 5 || total.Elapsed.TotalSeconds < 2)
    {
        var sink = new Sink();
        long start = Stopwatch.GetTimestamp();
        await rewrite(new ChunkedSource(page), sink);
        firstByte.Add(Stopwatch.GetElapsedTime(start, sink.FirstWrite).TotalMicroseconds);
        ops++;
    }
    total.Stop();
    allocated = GC.GetTotalAllocatedBytes(precise: true) - allocated;
    firstByte.Sort();
    Console.WriteLine($"{total.Elapsed.TotalMicroseconds / ops} {allocated / (double)ops} {firstByte[ops / 2]}");
}

// ---- Orchestration: one process per measurement. ----

void Orchestrate(string[] pages)
{
    Console.WriteLine("| page | task | contender | ms/doc | MB/s | managed KB/doc | first byte µs | peak RSS MB |");
    Console.WriteLine("|---|---|---|---:|---:|---:|---:|---:|");
    foreach (string name in pages)
    {
        long size = Load(name).Length;
        Console.WriteLine($"| {name} ({(size < 1024 ? $"{size} B" : $"{size / 1024} KB")}) | - | baseline (runtime + page) | | | | | {PeakRss("baseline", "static", name):F0} |");
        foreach (string task in tasks)
            foreach (string contender in contenders)
            {
                double[] r = Child(["time", contender, task, name]).Out.Split(' ').Select(double.Parse).ToArray();
                Console.WriteLine(
                    $"| {name} | {task} | {contender} | {r[0] / 1000:G3} | {size / r[0]:F0} | {r[1] / 1024:N1} | {r[2]:N0} | {PeakRss(contender, task, name):F0} |");
            }
    }
}

double PeakRss(string contender, string task, string page)
{
    bool mac = OperatingSystem.IsMacOS(); // BSD time reports bytes, GNU time reports KB
    string error = Child(["memory", contender, task, page], "/usr/bin/time", mac ? "-l" : "-v").Error;
    var match = Regex.Match(error, mac ? @"(\d+)\s+maximum resident set size" : @"Maximum resident set size \(kbytes\): (\d+)");
    return double.Parse(match.Groups[1].Value) / (mac ? 1024 * 1024 : 1024);
}

(string Out, string Error) Child(string[] arguments, params string[] wrapper)
{
    string[] command = [.. wrapper, Environment.ProcessPath!,
        .. Environment.ProcessPath!.EndsWith("dotnet") ? new[] { typeof(Sink).Assembly.Location } : [], .. arguments];
    var info = new ProcessStartInfo(command[0], command[1..]) { RedirectStandardOutput = true, RedirectStandardError = true };
    using var process = Process.Start(info)!;
    var error = process.StandardError.ReadToEndAsync();
    string output = process.StandardOutput.ReadToEnd();
    process.WaitForExit();
    return process.ExitCode == 0 ? (output, error.Result) : throw new InvalidOperationException(error.Result);
}

// ---- Equivalence: re-parse every output and compare what the tasks touch. ----

async Task<int> Check()
{
    int differences = 0;
    var parser = new HtmlParser();
    foreach (string name in new[] { "tiny", "py", "stub", "big", "html52" })
    {
        byte[] page = Load(name);
        foreach (string task in tasks)
        {
            var seen = new Dictionary<string, Dictionary<string, List<string>>>();
            foreach (string contender in contenders)
            {
                var sink = new Sink(keep: true);
                await Rewriter(contender, task)(new ChunkedSource(page), sink);
                sink.Kept!.Position = 0;
                using var document = parser.ParseDocument(sink.Kept);
                // Images inside <noscript> are excluded: lol_html reads noscript as text (as a browser
                // with scripting on does), the DOM libraries read elements there and change them.
                seen[contender] = new()
                {
                    ["a href|rel"] = [.. document.QuerySelectorAll("a[href]").Select(a => $"{a.GetAttribute("href")}|{a.GetAttribute("rel")}")],
                    ["img src|loading"] = [.. document.QuerySelectorAll("img").Where(i => i.Closest("noscript") is null).Select(i => $"{i.GetAttribute("src")}|{i.GetAttribute("loading")}")],
                    ["head scripts"] = [.. document.Head!.QuerySelectorAll("script").Select(s => $"{s.GetAttribute("src")}|{s.HasAttribute("defer")}|{s.TextContent.Length}")],
                    ["element count"] = [document.All.Length.ToString()],
                    ["body text"] = [Regex.Replace(document.Body!.TextContent, @"\s+", "")],
                };
            }
            foreach (string contender in contenders[1..])
                foreach (var (what, expected) in seen["taskferry"])
                {
                    var actual = seen[contender][what];
                    if (expected.SequenceEqual(actual))
                        continue;
                    differences++;
                    int at = expected.Zip(actual).TakeWhile(p => p.First == p.Second).Count();
                    string Show(List<string> l) => at >= l.Count ? "<none>" : l[at][..Math.Min(100, l[at].Length)];
                    Console.WriteLine($"DIFF {name}/{task} {what}: taskferry has {expected.Count}, {contender} has {actual.Count}; " +
                        $"first at #{at}: '{Show(expected)}' vs '{Show(actual)}'");
                }
            var t = seen["taskferry"];
            Console.WriteLine($"checked {name}/{task}: {t["a href|rel"].Count} links, {t["img src|loading"].Count} images, {t["head scripts"].Count} head scripts");
        }
    }
    Console.WriteLine($"{differences} difference(s)");
    return differences == 0 ? 0 : 1;
}

static string FindSampleDir()
{
    for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        if (File.Exists(Path.Combine(dir.FullName, "bench", "fetch-corpus.sh")))
            return dir.FullName;
    throw new InvalidOperationException("Run from inside samples/HtmlRewriter.");
}

/// <summary>The page, handed out at most 16 KB per read, like a network body.</summary>
sealed class ChunkedSource(byte[] data) : Stream
{
    private int _position;

    public override int Read(Span<byte> buffer)
    {
        int count = Math.Min(Math.Min(buffer.Length, 16 * 1024), data.Length - _position);
        data.AsSpan(_position, count).CopyTo(buffer);
        _position += count;
        return count;
    }

    public override int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));
    public override ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default) => new(Read(buffer.Span));
    public override bool CanRead => true;
    public override bool CanSeek => false;
    public override bool CanWrite => false;
    public override long Length => throw new NotSupportedException();
    public override long Position { get => _position; set => throw new NotSupportedException(); }
    public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
    public override void SetLength(long value) => throw new NotSupportedException();
    public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    public override void Flush() { }
}

/// <summary>Discards (or keeps) the output and notes when the first byte arrived.</summary>
sealed class Sink(bool keep = false) : Stream
{
    public long FirstWrite { get; private set; }
    public MemoryStream? Kept { get; } = keep ? new MemoryStream() : null;

    public override void Write(ReadOnlySpan<byte> buffer)
    {
        if (FirstWrite == 0 && buffer.Length > 0)
            FirstWrite = Stopwatch.GetTimestamp();
        Kept?.Write(buffer);
    }

    public override void Write(byte[] buffer, int offset, int count) => Write(buffer.AsSpan(offset, count));
    public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
    {
        Write(buffer.Span);
        return default;
    }
    public override bool CanRead => false;
    public override bool CanSeek => false;
    public override bool CanWrite => true;
    public override long Length => throw new NotSupportedException();
    public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
    public override int Read(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
    public override void SetLength(long value) => throw new NotSupportedException();
    public override void Flush() { }
}
