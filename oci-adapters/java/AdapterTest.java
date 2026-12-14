import java.nio.charset.StandardCharsets;
public final class AdapterTest {
    static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }
    static byte[] request(String params) {
        return ("{\"params\":"+params+",\"context\":{\"handle\":\"opaque\",\"invocationId\":\"test\",\"deadline\":\"2030-01-01T00:00:00Z\"}}").getBytes(StandardCharsets.UTF_8);
    }
    public static void main(String[] args) throws Exception {
        for (String workload : new String[]{
            "json-transform","text-regex","hash-sha256"
        }) {
            var dir=java.nio.file.Path.of("/fixtures",workload);
            Object input=Json.parse(java.nio.file.Files.readString(dir.resolve("input.json")));
            Object expected=Json.parse(java.nio.file.Files.readString(dir.resolve("expected.json")));
            check(expected.equals(Example.handle(input,null)));
        }
        check(Example.handle(Json.parse("{\"data\":\"falcone\"}"),null).equals(java.util.Map.of("sha256","fcab939af6df38b25bf577074666c1def4e96c47a6e0a7137eb17a195315181d")));
        int[] calls={
            0
        };
        Adapter.Handler handler=(p,c)-> {
            calls[0]++;
            return null;
        };
        check(Adapter.invoke("{".getBytes(StandardCharsets.UTF_8),handler).code()==400);
        check(Adapter.invoke(request("\""+"a".repeat(5999998)+"\""),handler).code()==200);
        check(Adapter.invoke(request("\""+"a".repeat(5999999)+"\""),handler).code()==413);
        check(calls[0]==1);
        check(Adapter.invoke(request(Json.write("é".repeat(2999999))),handler).code()==200);
        check(Adapter.invoke(request(Json.write("é".repeat(2999999)+"x")),handler).code()==413);
        check(Adapter.invoke(request("null"),(p,c)-> {
            throw new Exception("private details");
        }).code()==200);
        var oversized=Adapter.invoke(request("null"),(p,c)->"x".repeat(6000000));
        check(oversized.code()==200 && ((java.util.Map<?,?>)oversized.body()).get("status").equals("error"));
        var logged=Adapter.invoke(request("null"),(p,c)-> {
            c.logs().append("x".repeat(256001)); return null;
        });
        check(((String)((java.util.Map<?,?>)logged.body()).get("logs")).endsWith("[TRUNCATED]"));
        String logs=Adapter.truncate("😀".repeat(100000));
        check(logs.endsWith("[TRUNCATED]"));
        check(logs.getBytes(StandardCharsets.UTF_8).length<=256000);
        check(Adapter.truncate("x".repeat(256000)).endsWith("[TRUNCATED]"));
        try {
            Adapter.port(null);
            throw new AssertionError();
        }
        catch (IllegalArgumentException expected) {
        }
        for (String invalid : new String[]{
            "01", "[1,]", "{\"x\":1,}", "\"\\uD800\""
        }) {
            try {
                Json.parse(invalid);
                throw new AssertionError();
            }
            catch (IllegalArgumentException expected) {
            }
        }
    }
}
