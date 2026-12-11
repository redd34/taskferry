// Real-workload comparison: the Hugging Face `tokenizers` crate through taskferry (TokenizerEngine in
// crates/taskferry-example/src/hf_tokenizer.rs) versus Microsoft.ML.Tokenizers, on the same models and
// the same corpus. Methodology and results: docs/SHOWCASE.md. Run it with scripts/showcase.sh.
//
//   TokenizerShowcase [--data <dir>] [--seconds <s>] parity      ids must match on every paragraph
//   TokenizerShowcase [--data <dir>] [--seconds <s>] throughput  closed-loop runs at 1/8/64 callers
//   TokenizerShowcase [--data <dir>] bdn [BenchmarkDotNet args]  per-call BenchmarkDotNet suite
// With no command: parity, then throughput.
using BenchmarkDotNet.Running;
using TokenizerShowcase;

string data = "target/showcase-data";
double seconds = 2;
var rest = new List<string>();
for (int i = 0; i < args.Length; i++)
{
    if (args[i] == "--data") data = args[++i];
    else if (args[i] == "--seconds") seconds = double.Parse(args[++i], System.Globalization.CultureInfo.InvariantCulture);
    else rest.Add(args[i]);
}
Workload.DataDir = Path.GetFullPath(data);
string command = rest.Count > 0 ? rest[0] : "all";

if (command == "bdn")
{
    BenchmarkSwitcher.FromAssembly(typeof(Program).Assembly).Run([.. rest.Skip(1)]);
    return 0;
}

Harness.PrintMachine();
int failures = 0;
foreach (string model in Workload.Models)
{
    using var w = Workload.Load(model);
    Console.WriteLine($"\n## {w.Name}: {w.Texts.Length} paragraphs, {w.Utf8Bytes:N0} UTF-8 bytes");
    if (command is "parity" or "all") failures += Harness.Parity(w);
    if (command is "throughput" or "all") await Harness.Throughput(w, seconds);
}
return failures == 0 ? 0 : 1;
