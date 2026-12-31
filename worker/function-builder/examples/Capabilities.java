import java.util.ArrayList;
import java.util.List;
import java.util.Map;
public class Function {
 public static Object main(Map<String, Object> p) {
  try {
   if (p.containsKey("secret")) return Map.of("secret", Falcone.secret((String) p.get("secret")));
   int attempts = "21".equals(p.get("repeat")) ? 21 : 1;
   byte[] requestBody = new byte[] {0, (byte) 255, (byte) 195, (byte) 169};
   if (p.containsKey("large")) {
    requestBody = new byte[65536];
    int filled;
    if ("text".equals(p.get("large"))) {
     requestBody[0] = (byte) 195; requestBody[1] = (byte) 169; filled = 2;
    } else {
     for (int i = 0; i < 256; i++) requestBody[i] = (byte) i;
     filled = 256;
    }
    while (filled < requestBody.length) {
     System.arraycopy(requestBody, 0, requestBody, filled, filled);
     filled *= 2;
    }
   }
   Falcone.Response r = null;
   for (int i = 0; i < attempts; i++) r = Falcone.http("POST", (String) p.get("url"), Map.of("x-function", "café"), requestBody);
   if (p.containsKey("large")) {
    return Map.of("status", r.status, "length", r.body.length, "first", r.body[0] & 255,
      "last", r.body[r.body.length - 1] & 255, "headerCount", r.headers.size());
   }
   List<Integer> body = new ArrayList<>();
   for (byte value : r.body) body.add(value & 255);
   return Map.of("status", r.status, "headers", r.headers, "body", body, "text", r.text());
  } catch (RuntimeException error) { return Map.of("error", error.getMessage()); }
 }
}
