using System;
using System.Diagnostics;
using System.Text.Json.Nodes;

// Clock probe: every customary "now" call, as milliseconds since 1970 (UTC).
public static class Function {
    // Read when the type starts: nothing from the build may be kept here.
    static readonly long Early = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();

    static long Millis(DateTime value) =>
        new DateTimeOffset(DateTime.SpecifyKind(value, DateTimeKind.Utc)).ToUnixTimeMilliseconds();

    public static JsonNode? Main(JsonObject p) {
        var dates = new JsonArray(DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(), Millis(DateTime.UtcNow),
            Millis(DateTime.Now), DateTimeOffset.Now.ToUnixTimeMilliseconds());
        var watch = Stopwatch.StartNew();
        Console.WriteLine("tick"); // The test's host takes 30 ms to accept this line.
        var steady = new JsonArray((JsonNode?)JsonValue.Create(0.0));
        for (var i = 0; i < 20; i++) {
            steady.Add((JsonNode?)JsonValue.Create(watch.Elapsed.TotalMilliseconds));
        }
        return new JsonObject { ["dates"] = dates, ["steady"] = steady, ["early"] = Early };
    }
}
