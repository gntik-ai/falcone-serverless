using System.Text;
using System.Text.Json.Nodes;
public static class AdapterTests {
    static void Check(bool ok) { if (!ok) throw new Exception("assertion failed"); }
    sealed class Counter : IHandler { public int Calls; public JsonNode? Handle(JsonNode? p, InvocationContext c) { Calls++; return null; } }
    sealed class Oversized : IHandler { public JsonNode? Handle(JsonNode? p, InvocationContext c) { c.Logs.Append(new string('x', 256001)); return JsonValue.Create(new string('x', 6000000)); } }
    static byte[] Request(int length) => RequestText(new string('a', length));
    static byte[] RequestText(string text) => Encoding.UTF8.GetBytes("{\"params\":\"" + text + "\",\"context\":{\"handle\":\"opaque\",\"invocationId\":\"test\",\"deadline\":\"2030-01-01T00:00:00Z\"}}");
    public static void Run() {
        foreach (string workload in new[]{"json-transform", "text-regex", "hash-sha256"}) {
            var input = JsonNode.Parse(File.ReadAllText($"/fixtures/{workload}/input.json"));
            var expected = JsonNode.Parse(File.ReadAllText($"/fixtures/{workload}/expected.json"));
            Check(JsonNode.DeepEquals(expected, new Example().Handle(input, new("opaque", "test", "2030-01-01T00:00:00Z", new Logs()))));
        }
        Check(JsonNode.DeepEquals(new Example().Handle(JsonNode.Parse("{\"data\":\"falcone\"}"), new("opaque", "test", "2030-01-01T00:00:00Z", new Logs())), JsonNode.Parse("{\"sha256\":\"fcab939af6df38b25bf577074666c1def4e96c47a6e0a7137eb17a195315181d\"}")));
        var handler = new Counter();
        Check(Adapter.Invoke(Encoding.UTF8.GetBytes("{"), handler).Code == 400);
        Check(Adapter.Invoke(Request(5999998), handler).Code == 200);
        Check(Adapter.Invoke(Request(5999999), handler).Code == 413); Check(handler.Calls == 1);
        Check(Adapter.Invoke(RequestText(new string('é', 2999999)), handler).Code == 200);
        Check(Adapter.Invoke(RequestText(new string('é', 2999999) + "x"), handler).Code == 413);
        var oversized = Adapter.Invoke(Request(0), new Oversized());
        Check(oversized.Code == 200 && oversized.Body!["status"]!.GetValue<string>() == "error");
        Check(oversized.Body!["logs"]!.GetValue<string>().EndsWith("[TRUNCATED]"));
        string logs = Logs.Truncate(string.Concat(Enumerable.Repeat("😀", 100000))); Check(logs.EndsWith("[TRUNCATED]") && Encoding.UTF8.GetByteCount(logs) <= 256000);
        Check(Logs.Truncate(new string('x', 256000)).EndsWith("[TRUNCATED]"));
        foreach (string invalid in new[]{"0", "65536", "18080\n", " 18080", "+18080"}) {
            bool rejected = false; try { Adapter.Port(invalid); } catch (ArgumentException) { rejected = true; } Check(rejected);
        }
        bool refused = false; try { Adapter.Port(null); } catch (ArgumentException) { refused = true; } Check(refused);
    }
}
