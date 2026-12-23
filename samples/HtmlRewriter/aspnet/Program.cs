// Rewrite HTML on its way to the client:  dotnet run  then open the printed URL.
using System.Net;
using LolHtml;

var app = WebApplication.CreateBuilder(args).Build();

// Build the rules once; every request gets its own HtmlRewriter.
var rules = HtmlRules.Create();
rules.SetAttribute("img", "loading", "lazy");
// The delegate sees HTML source text, so decode `&amp;` before putting the URL into a query string.
rules.RewriteAttribute("a[href]", "href", href => "/out?to=" + Uri.EscapeDataString(WebUtility.HtmlDecode(href)));
rules.Append("head", "<script src=\"/analytics.js\" defer></script>");

// Stands in for the upstream response of a proxy (HttpClient's content stream).
byte[] upstream = "<html><head></head><body><img src=a.png><a href='https://example.com/?a=1&amp;b=2'>x</a></body></html>"u8.ToArray();

app.MapGet("/", (HttpContext context) => Results.Stream(
    body => rules.RewriteAsync(new MemoryStream(upstream), body, context.RequestAborted),
    "text/html; charset=utf-8"));

app.Run();
