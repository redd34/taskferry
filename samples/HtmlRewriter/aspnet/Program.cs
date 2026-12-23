// Rewrite HTML on its way to the client:  dotnet run  then open the printed URL.
using LolHtml;

var app = WebApplication.CreateBuilder(args).Build();

// Build the rules once; every request gets its own HtmlRewriter.
var rules = HtmlRules.Create();
rules.SetAttribute("img", "loading", "lazy");
rules.RewriteAttribute("a[href]", "href", href => "/out?to=" + Uri.EscapeDataString(href));
rules.Append("head", "<script src=\"/analytics.js\" defer></script>");

// Stands in for the upstream response of a proxy (HttpClient's content stream).
byte[] upstream = "<html><head></head><body><img src=a.png><a href=https://example.com>x</a></body></html>"u8.ToArray();

app.MapGet("/", (HttpContext context) => Results.Stream(
    body => rules.RewriteAsync(new MemoryStream(upstream), body, context.RequestAborted),
    "text/html; charset=utf-8"));

app.Run();
