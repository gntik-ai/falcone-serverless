using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;

public sealed class Logs {
    string text = "";
    public void Append(string value) { text = Truncate(text + value); }
    public override string ToString() => text;
    public static string Truncate(string value) {
        if (Encoding.UTF8.GetByteCount(value) < 256000) return value;
        var b = new StringBuilder(); int bytes = 0;
        foreach (var rune in value.EnumerateRunes()) { if (bytes + rune.Utf8SequenceLength > 255989) break; b.Append(rune); bytes += rune.Utf8SequenceLength; }
        return b + "[TRUNCATED]";
    }
}
public sealed record InvocationContext(string Handle, string InvocationId, string Deadline, Logs Logs);
public interface IHandler { JsonNode? Handle(JsonNode? parameters, InvocationContext context); }
public static class Adapter {
    public static readonly JsonSerializerOptions JsonOptions = new() { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };
    public static int Port(string? value) {
        if (value is null || !Regex.IsMatch(value, "^[0-9]+\\z") || !int.TryParse(value, out int port) || port < 1 || port > 65535) throw new ArgumentException("PORT required in 1..65535");
        return port;
    }
    // Emit decoded Unicode directly, matching the contract's compact UTF-8 byte
    // accounting rather than counting optional serializer \u escapes.
    static byte[] Encode(JsonNode? node) => Encoding.UTF8.GetBytes(Compact(node));
    static string Quote(string value) {
        var b = new StringBuilder("\"");
        foreach (char c in value) {
            b.Append(c switch {
                '"' => "\\\"", '\\' => "\\\\", '\b' => "\\b", '\f' => "\\f", '\n' => "\\n", '\r' => "\\r", '\t' => "\\t",
                < ' ' => "\\u" + ((int)c).ToString("x4"), _ => c.ToString()
            });
        }
        return b.Append('"').ToString();
    }
    static string Compact(JsonNode? node) => node switch {
        null => "null",
        JsonObject obj => "{" + string.Join(",", obj.Select(pair => Quote(pair.Key) + ":" + Compact(pair.Value))) + "}",
        JsonArray array => "[" + string.Join(",", array.Select(Compact)) + "]",
        _ when node.GetValueKind() == JsonValueKind.String => Quote(node.GetValue<string>()),
        _ => node.ToJsonString(JsonOptions)
    };
    public static (int Code, JsonNode? Body) Invoke(byte[] bytes, IHandler handler) {
        JsonNode? parameters; string handle, id, deadline;
        try {
            // JsonNode rejects duplicate object keys when materializing objects.
            var request = JsonNode.Parse(bytes)!.AsObject();
            if (request.Count != 2 || !request.ContainsKey("params") || !request.ContainsKey("context")) return (400, null);
            var context = request["context"]!.AsObject();
            if (context.Count != 3 || !context.ContainsKey("handle") || !context.ContainsKey("invocationId") || !context.ContainsKey("deadline")) return (400, null);
            handle = context["handle"]!.GetValue<string>(); id = context["invocationId"]!.GetValue<string>(); deadline = context["deadline"]!.GetValue<string>();
            if (handle.EnumerateRunes().Count() is < 1 or > 4096 || id.EnumerateRunes().Count() is < 1 or > 256 || !Regex.IsMatch(deadline, "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z\\z")) return (400, null);
            // Validate calendar/time independently of fractional precision (DateTime supports only seven digits).
            _ = DateTime.ParseExact(deadline[..19], "yyyy-MM-dd'T'HH:mm:ss", System.Globalization.CultureInfo.InvariantCulture, System.Globalization.DateTimeStyles.None);
            parameters = request["params"];
            if (Encode(parameters).Length > 6000000) return (413, null);
        } catch (Exception) { return (400, null); }
        var logs = new Logs(); string status = "success"; JsonNode? result;
        try { result = handler.Handle(parameters, new(handle, id, deadline, logs)); if (Encode(result).Length > 6000000) throw new InvalidOperationException(); }
        catch (Exception) { status = "error"; result = JsonValue.Create("handler failed"); }
        return (200, new JsonObject { ["status"] = status, ["result"] = result?.DeepClone(), ["logs"] = logs.ToString() });
    }
    public static async Task Serve(IHandler handler) {
        int port = Port(Environment.GetEnvironmentVariable("PORT"));
        // Do not load ambient environment variables, appsettings, user secrets or
        // endpoint configuration. PORT is the adapter's sole startup input.
        var builder = WebApplication.CreateEmptyBuilder(new WebApplicationOptions {
            Args = [], ContentRootPath = "/tmp", EnvironmentName = Environments.Production,
            ApplicationName = typeof(Adapter).Assembly.GetName().Name
        });
        builder.WebHost.UseKestrelCore();
        builder.Host.UseConsoleLifetime();
        builder.Services.AddRouting();
        builder.Logging.ClearProviders();
        builder.WebHost.ConfigureKestrel(options => { options.Listen(System.Net.IPAddress.Loopback, port); options.Limits.MaxRequestBodySize = 8000000; options.AddServerHeader = false; });
        builder.Services.Configure<HostOptions>(options => options.ShutdownTimeout = TimeSpan.FromSeconds(5));
        var app = builder.Build();
        app.Run(async http => {
            (int Code, JsonNode? Body) reply;
            if (http.Request.Method == "GET" && http.Request.Path == "/healthz") reply = (200, new JsonObject());
            else if (http.Request.Method != "POST" || http.Request.Path != "/invoke") reply = (404, null);
            else if (http.Request.ContentLength is null || http.Request.Headers.ContainsKey("Transfer-Encoding") || !Regex.IsMatch(http.Request.ContentType ?? "", "^application/json(?:\\s*;.*)?\\z", RegexOptions.IgnoreCase)) reply = (400, null);
            else if (http.Request.ContentLength > 8000000) reply = (413, null);
            else { using var body = new MemoryStream(); await http.Request.Body.CopyToAsync(body); reply = Invoke(body.ToArray(), handler); }
            byte[] output = Encode(reply.Body); http.Response.StatusCode = reply.Code; http.Response.ContentType = "application/json"; http.Response.ContentLength = output.Length; http.Response.Headers.Connection = "close"; await http.Response.Body.WriteAsync(output);
        });
        await app.RunAsync();
    }
}
