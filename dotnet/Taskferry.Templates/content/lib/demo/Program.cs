using TemplateNamespace;

using var greeter = Greeter.Create("C#");
Console.WriteLine(await greeter.GreetAsync());

await foreach (uint n in greeter.Countdown(3))
    Console.WriteLine(n);

try
{
    Greeter.Create("");
}
catch (Taskferry.Runtime.RustFfiException e)
{
    Console.WriteLine($"Rust error {e.ErrorCode}: {e.Message}");
}
