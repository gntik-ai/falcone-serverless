using System.Linq;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using System.Text;
using System;
namespace FunctionWorld.wit.exports.falcone.host;

// Generated bindings implement falcone:host/handler@0.2.0 in the function world.
public class HandlerImpl : IHandler {
    public static byte[] Handle(byte[] parameters) {
        var input = JsonNode.Parse(parameters)!.AsObject();
        JsonObject output;
        if (input.ContainsKey("items")) {
            var items = input["items"]!.AsArray();
            output = new JsonObject {
                ["count"] = items.Count,
                ["names"] = new JsonArray(items.Select(i => (JsonNode?)JsonValue.Create(i!["name"]!.GetValue<string>())).ToArray()),
                ["total"] = items.Sum(i => i!["qty"]!.GetValue<int>())
            };
        } else if (input.ContainsKey("pattern")) {
            output = new JsonObject { ["matches"] = new JsonArray(
                Regex.Matches(input["text"]!.GetValue<string>(), input["pattern"]!.GetValue<string>())
                    .Select(m => (JsonNode?)JsonValue.Create(m.Value)).ToArray()) };
        } else {
            output = new JsonObject { ["sha256"] = Convert.ToHexString(
                ManagedSha256.HashData(Encoding.UTF8.GetBytes(input["data"]!.GetValue<string>()))).ToLowerInvariant() };
        }
        return Encoding.UTF8.GetBytes(output.ToJsonString());
    }
}
