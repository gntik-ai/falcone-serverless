import com.sun.net.httpserver.*;
import java.net.*;
import java.nio.*;
import java.nio.charset.*;
import java.time.*;
import java.util.*;
public final class Adapter {
    public interface Handler {
        Object handle(Object params, Context context) throws Exception;
    }
    public record Context(String handle, String invocationId, String deadline, Logs logs) {
    }
    public static final class Logs {
        private String text = "";
        public void append(String value) {
            text = truncate(text + value);
        }
        public String value() {
            return text;
        }
    }
    static String truncate(String value) {
        if (value.getBytes(StandardCharsets.UTF_8).length < 256000) return value;
        var b = new StringBuilder();
        int bytes = 0;
        for (int cp : value.codePoints().toArray()) {
            int n = new String(Character.toChars(cp)).getBytes(StandardCharsets.UTF_8).length;
            if (bytes+n > 255989) break;
            b.appendCodePoint(cp);
            bytes += n;
        }
        return b + "[TRUNCATED]";
    }
    static int port(String value) {
        if (value == null || !value.matches("[0-9]+")) throw new IllegalArgumentException("PORT required");
        int p = Integer.parseInt(value);
        if (p < 1 || p > 65535) throw new IllegalArgumentException("invalid PORT");
        return p;
    }
    record Reply(int code, Object body) {
    }
    static Reply invoke(byte[] bytes, Handler handler) {
        try {
            String raw = StandardCharsets.UTF_8.newDecoder().onMalformedInput(CodingErrorAction.REPORT).decode(ByteBuffer.wrap(bytes)).toString();
            Object parsed = Json.parse(raw);
            if (!(parsed instanceof Map<?,?> r) || !r.keySet().equals(Set.of("params","context")) || !(r.get("context") instanceof Map<?,?> c) || !c.keySet().equals(Set.of("handle","invocationId","deadline"))) return new Reply(400,null);
            for (String key : List.of("handle","invocationId","deadline")) if (!(c.get(key) instanceof String)) return new Reply(400,null);
            String h=(String)c.get("handle"), id=(String)c.get("invocationId"), d=(String)c.get("deadline");
            if (h.isEmpty() || h.codePointCount(0,h.length())>4096 || id.isEmpty() || id.codePointCount(0,id.length())>256 || !d.matches("[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z")) return new Reply(400,null);
            LocalDateTime.parse(d.substring(0,d.length()-1));
            if (Json.write(r.get("params")).getBytes(StandardCharsets.UTF_8).length > 6000000) return new Reply(413,null);
            var logs = new Logs();
            Object result;
            String status="success";
            try {
                result=handler.handle(r.get("params"),new Context(h,id,d,logs));
                if (Json.write(result).getBytes(StandardCharsets.UTF_8).length > 6000000) throw new IllegalArgumentException();
            }
            catch (Exception e) {
                status="error";
                result="handler failed";
            }
            var envelope = new LinkedHashMap<String,Object>();
            envelope.put("status",status);
            envelope.put("result",result);
            envelope.put("logs",logs.value());
            return new Reply(200,envelope);
        }
        catch (Exception e) {
            return new Reply(400,null);
        }
    }
    public static void serve(Handler handler) throws Exception {
        var server=HttpServer.create(new InetSocketAddress("127.0.0.1",port(System.getenv("PORT"))),0);
        server.createContext("/", exchange -> {
            Reply reply;
            String path = exchange.getRequestURI().getPath();
            String method = exchange.getRequestMethod();
            if (path.equals("/healthz") && method.equals("GET")) {
                reply = new Reply(200, Map.of());
            } else if (!path.equals("/invoke") || !method.equals("POST")) {
                reply = new Reply(404, null);
            } else if (exchange.getRequestHeaders().containsKey("Transfer-Encoding")
                    || !exchange.getRequestHeaders().containsKey("Content-Length")
                    || !Optional.ofNullable(exchange.getRequestHeaders().getFirst("Content-Type"))
                        .orElse("").matches("(?i)application/json(?:\\s*;.*)?")) {
                reply = new Reply(400, null);
            } else {
                byte[] body = exchange.getRequestBody().readNBytes(8000001);
                reply = body.length > 8000000 ? new Reply(413, null) : invoke(body, handler);
            }
            byte[] out = Json.write(reply.body()).getBytes(StandardCharsets.UTF_8);
            exchange.getResponseHeaders().set("Content-Type", "application/json");
            exchange.getResponseHeaders().set("Connection", "close");
            exchange.sendResponseHeaders(reply.code(), out.length);
            exchange.getResponseBody().write(out);
            exchange.close();
        });
        Runtime.getRuntime().addShutdownHook(new Thread(() -> server.stop(0)));
        server.start();
    }
}
