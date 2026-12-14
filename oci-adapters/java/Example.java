import java.util.*;
import java.math.BigDecimal;
import java.security.MessageDigest;
import java.nio.charset.StandardCharsets;
import java.util.regex.Pattern;
public final class Example {
    static Object handle(Object params, Adapter.Context context) throws Exception {
        if (params instanceof String data) return Map.of("sha256",HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(data.getBytes(StandardCharsets.UTF_8))));
        if (!(params instanceof Map<?,?> p)) return params;
        if (p.get("count") instanceof BigDecimal count && p.get("name") instanceof String name) return Map.of("count",count.add(BigDecimal.ONE),"name",name);
        if (p.get("text") instanceof String text && !p.containsKey("pattern")) {
            var matches=new ArrayList<String>();
            var matcher=Pattern.compile("[0-9]+").matcher(text);
            while (matcher.find()) matches.add(matcher.group());
            return matches;
        }
        if (p.get("items") instanceof List<?> items) {
            var names=new ArrayList<Object>();
            BigDecimal total=BigDecimal.ZERO;
            for (Object item : items) {
                var i=(Map<?,?>)item;
                names.add(i.get("name"));
                total=total.add((BigDecimal)i.get("qty"));
            }
            return Map.of("count",items.size(),"names",names,"total",total);
        }
        if (p.get("pattern") instanceof String pattern) {
            var matches=new ArrayList<String>();
            var matcher=Pattern.compile(pattern).matcher((String)p.get("text"));
            while (matcher.find()) matches.add(matcher.group());
            return Map.of("matches",matches);
        }
        if (p.get("data") instanceof String data) return Map.of("sha256",HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(data.getBytes(StandardCharsets.UTF_8))));
        return params;
    }
    public static void main(String[] args) throws Exception {
        Adapter.serve(Example::handle);
    }
}
