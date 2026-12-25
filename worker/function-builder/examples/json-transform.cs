using System;
using System.Linq;
using System.Text.Json.Nodes;

public static class Function {
    record Item(string Name, int Price, int Quantity);
    public static JsonNode? Main(JsonObject p) {
        switch (p["mode"]?.GetValue<string>()) {
            case "clock": return JsonValue.Create(DateTime.UtcNow.ToString("yyyy-MM-dd"));
            case "error": Console.WriteLine("before error"); throw new ArgumentException("bad input");
            case "long-error": throw new InvalidOperationException(new string('é', 4096));
            case "log-lines": for (int i = 0; i < 205; i++) Console.WriteLine("y"); return JsonValue.Create(1);
            case "log-bytes": Console.Write(new string('é', 9000)); return JsonValue.Create(2);
            case "prints": Console.Write("head"); Console.Out.WriteLine("tail"); Console.Error.WriteLine("error stream"); return JsonValue.Create(3);
            case "echo": return p["value"]?.DeepClone();
        }
        var items = p["items"]!.AsArray().Select(i => new Item(i!["name"]!.GetValue<string>(),
            i["price"]!.GetValue<int>(), i["quantity"]!.GetValue<int>())).ToArray();
        Console.WriteLine($"items {items.Length}");
        return new JsonObject {
            ["count"] = items.Length,
            ["total"] = items.Sum(i => i.Price * i.Quantity),
            ["names"] = new JsonArray(items.Select(i => i.Name.ToUpperInvariant()).OrderBy(n => n)
                .Select(n => (JsonNode?)JsonValue.Create(n)).ToArray())
        };
    }
}
