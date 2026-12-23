using System.Text;
using LolHtml;
using Taskferry.Runtime;

const string page = """
    <html><head><title>Demo</title></head>
    <body><img src="cat.png"><a href="/docs">Docs</a><div class="ad">Buy!</div></body></html>
    """;

using var rules = HtmlRules.Create();
rules.SetAttribute("img", "loading", "lazy");
rules.RewriteAttribute("a[href]", "href", href => "https://proxy.example" + href);
rules.Append("head", "<script src=\"/analytics.js\" defer></script>");
rules.Remove(".ad");

using var source = new MemoryStream(Encoding.UTF8.GetBytes(page));
using var destination = new MemoryStream();
await rules.RewriteAsync(source, destination);
Console.WriteLine(Encoding.UTF8.GetString(destination.ToArray()));

// A bad selector is an exception, not a crash.
try
{
    rules.Remove("a:hover");
}
catch (RustFfiException e)
{
    Console.WriteLine($"Expected error: {e.Message}");
}

// So is an exception thrown by a delegate: it comes out of Write.
using var failing = HtmlRules.Create();
failing.RewriteAttribute("img", "src", _ => throw new InvalidOperationException("no such image"));
using var rewriter = HtmlRewriter.Create(failing);
try
{
    rewriter.Write("<img src=x>"u8).Dispose();
}
catch (RustFfiException e)
{
    Console.WriteLine($"Expected error: {e.Message}");
}
