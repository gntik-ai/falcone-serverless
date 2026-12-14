using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using System.Security.Cryptography;
using System.Text;

if (args.SequenceEqual(new[]{"--self-test"})) { AdapterTests.Run(); return; }
await Adapter.Serve(new Example());
public sealed class Example : IHandler {
    public JsonNode? Handle(JsonNode? parameters, InvocationContext context) {
        if (parameters is JsonValue scalar && scalar.TryGetValue<string>(out var value)) return new JsonObject { ["sha256"] = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(value))).ToLowerInvariant() };
        if (parameters is not JsonObject input) return parameters?.DeepClone();
        if (input["count"] is JsonValue count && input["name"] is JsonValue name) return new JsonObject { ["count"] = count.GetValue<int>() + 1, ["name"] = name.GetValue<string>() };
        if (input["text"] is JsonValue text && !input.ContainsKey("pattern")) return new JsonArray(Regex.Matches(text.GetValue<string>(), "[0-9]+").Select(m => (JsonNode?)JsonValue.Create(m.Value)).ToArray());
        if (input["items"] is JsonArray items) return new JsonObject {
            ["count"] = items.Count, ["names"] = new JsonArray(items.Select(i => i!["name"]!.DeepClone()).ToArray()), ["total"] = items.Sum(i => i!["qty"]!.GetValue<int>()) };
        if (input["pattern"] is JsonValue pattern) return new JsonObject { ["matches"] = new JsonArray(Regex.Matches(input["text"]!.GetValue<string>(), pattern.GetValue<string>(), RegexOptions.None, TimeSpan.FromSeconds(1)).Select(m => (JsonNode?)JsonValue.Create(m.Value)).ToArray()) };
        if (input["data"] is JsonValue data) return new JsonObject { ["sha256"] = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(data.GetValue<string>()))).ToLowerInvariant() };
        return parameters.DeepClone();
    }
}
