// Trusted facade: Java reaches the same immutable helper as JavaScript.
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.Map;
import org.teavm.jso.JSBody;
import org.teavm.jso.JSByRef;
import org.teavm.jso.JSObject;

public final class Falcone {
    private Falcone() { }
    public static final class Response {
        public final int status;
        public final Map<String, String> headers;
        public final byte[] body;
        private Response(int status, Map<String, String> headers, byte[] body) {
            this.status = status; this.headers = headers; this.body = body;
        }
        public String text() { return new String(body, StandardCharsets.UTF_8); }
    }
    // JSByRef exposes primitive arrays as typed arrays, avoiding JSON numbers and
    // interpreted Java work for every byte in either direction.
    @JSBody(params = {"method", "url", "headers", "body"}, script = "try {"
        + "return globalThis.falcone.http(method, url, {headers:JSON.parse(headers), body:new Uint8Array(body.buffer, body.byteOffset, body.byteLength)});"
        + "} catch(e) { return {error:e.message}; }")
    private static native JSObject request(String method, String url, String headers, @JSByRef byte[] body);

    @JSBody(params = {"response"}, script = "return response.error || null;")
    private static native String error(JSObject response);
    @JSBody(params = {"response"}, script = "return response.status;")
    private static native int status(JSObject response);
    @JSBody(params = {"response"}, script = "return response.headers.length;")
    private static native int headerCount(JSObject response);
    @JSBody(params = {"response", "index"}, script = "return response.headers[index][0];")
    private static native String headerName(JSObject response, int index);
    @JSBody(params = {"response", "index"}, script = "return response.headers[index][1];")
    private static native String headerValue(JSObject response, int index);
    @JSBody(params = {"response"}, script = "return response.body.length;")
    private static native int length(JSObject response);
    @JSBody(params = {"response", "output"}, script = "output.set(response.body);")
    private static native void copyBody(JSObject response, @JSByRef byte[] output);

    @JSBody(params = {"name"}, script = "try { return JSON.stringify({value:globalThis.falcone.secret(name)}); }"
        + " catch(e) { return JSON.stringify({error:e.message}); }")
    private static native String get(String name);

    private static Map<?, ?> reply(String json) {
        Map<?, ?> result = (Map<?, ?>) FalconeBridge.parse(json);
        if (result.containsKey("error")) throw new IllegalStateException((String) result.get("error"));
        return result;
    }
    public static Response http(String method, String url, Map<String, String> headers, byte[] body) {
        try { return invokeHttp(method, url, headers, body); }
        catch (RuntimeException error) {
            String code = error.getMessage();
            if (!"HTTP_DENIED".equals(code) && !"HTTP_TIMEOUT".equals(code)
                    && !"HTTP_LIMIT".equals(code)) code = "HTTP_FAILED";
            throw new IllegalStateException(code);
        }
    }
    private static Response invokeHttp(String method, String url, Map<String, String> headers, byte[] body) {
        JSObject result = request(method, url, FalconeBridge.json(headers), body);
        String failure = error(result);
        if (failure != null) throw new IllegalStateException(failure);
        Map<String, String> fields = new LinkedHashMap<>();
        int count = headerCount(result);
        for (int i = 0; i < count; i++) fields.put(headerName(result, i), headerValue(result, i));
        byte[] output = new byte[length(result)];
        copyBody(result, output);
        return new Response(status(result), fields, output);
    }
    public static String secret(String name) { return (String) reply(get(name)).get("value"); }
}
