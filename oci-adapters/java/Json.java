import java.math.BigDecimal;
import java.util.*;
/** Strict, dependency-free JSON codec. Values are Map, List, String, BigDecimal, Boolean or null. */
final class Json {
    private final String s;
    private int p;
    private int depth;
    private Json(String s) {
        this.s = s;
    }
    static Object parse(String s) {
        var j = new Json(s);
        Object v = j.value();
        j.ws();
        if (j.p != s.length()) throw new IllegalArgumentException();
        return v;
    }
    private void ws() {
        while (p < s.length() && " \r\n\t".indexOf(s.charAt(p)) >= 0) p++;
    }
    private char take() {
        if (p == s.length()) throw new IllegalArgumentException();
        return s.charAt(p++);
    }
    private Object value() {
        ws();
        if (++depth > 128) throw new IllegalArgumentException();
        try {
            char c = take();
            if (c == '"') return string();
            if (c == '{') {
                var m = new LinkedHashMap<String,Object>();
                ws();
                if (p < s.length() && s.charAt(p) == '}') {
                    p++;
                    return m;
                }
                do {
                    ws();
                    if (take() != '"') throw new IllegalArgumentException();
                    String k = string();
                    ws();
                    if (take() != ':' || m.containsKey(k)) throw new IllegalArgumentException();
                    m.put(k, value());
                    ws();
                    c = take();
                }
                while (c == ',');
                if (c != '}') throw new IllegalArgumentException();
                return m;
            }
            if (c == '[') {
                var a = new ArrayList<Object>();
                ws();
                if (p < s.length() && s.charAt(p) == ']') {
                    p++;
                    return a;
                }
                do {
                    a.add(value());
                    ws();
                    c = take();
                }
                while (c == ',');
                if (c != ']') throw new IllegalArgumentException();
                return a;
            }
            p--;
            for (String literal : List.of("true", "false", "null")) if (s.startsWith(literal,p)) {
                p += literal.length();
                return literal.equals("null") ? null : Boolean.valueOf(literal);
            }
            int start = p;
            while (p < s.length() && "0123456789+-.eE".indexOf(s.charAt(p)) >= 0) p++;
            String n = s.substring(start,p);
            if (!n.matches("-?(0|[1-9][0-9]*)(\\.[0-9]+)?([eE][+-]?[0-9]+)?")) throw new IllegalArgumentException();
            return new BigDecimal(n);
        }
        finally {
            depth--;
        }
    }
    private String string() {
        var b = new StringBuilder();
        for (;;) {
            char c = take();
            if (c == '"') break;
            if (c < 32) throw new IllegalArgumentException();
            if (c == '\\') {
                c = take();
                c = switch(c) {
                    case '"','\\','/' -> c;
                    case 'b' -> '\b';
                    case 'f' -> '\f';
                    case 'n' -> '\n';
                    case 'r' -> '\r';
                    case 't' -> '\t';
                    case 'u' -> {
                        int n = Integer.parseInt(s.substring(p,p+4),16);
                        p += 4;
                        yield (char)n;
                    }
                    default -> throw new IllegalArgumentException();
                };
            }
            b.append(c);
        }
        String v = b.toString();
        for (int i=0;i<v.length();i++) if (Character.isSurrogate(v.charAt(i))) {
            if (!Character.isHighSurrogate(v.charAt(i)) || ++i == v.length() || !Character.isLowSurrogate(v.charAt(i))) throw new IllegalArgumentException();
        }
        return v;
    }
    static String write(Object v) {
        if (v == null) return "null";
        if (v instanceof String s) {
            var b = new StringBuilder("\"");
            for (char c : s.toCharArray()) {
                switch(c) {
                    case '"' -> b.append("\\\"");
                    case '\\' -> b.append("\\\\");
                    case '\b' -> b.append("\\b");
                    case '\f' -> b.append("\\f");
                    case '\n' -> b.append("\\n");
                    case '\r' -> b.append("\\r");
                    case '\t' -> b.append("\\t");
                    default -> {
                        if (c < 32) b.append(String.format("\\u%04x",(int)c));
                        else b.append(c);
                    }
                }
            }
            return b.append('"').toString();
        }
        if (v instanceof Map<?,?> m) {
            var a = new ArrayList<String>();
            m.forEach((k,x) -> a.add(write(k.toString())+":"+write(x)));
            return "{"+String.join(",",a)+"}";
        }
        if (v instanceof List<?> l) return "["+String.join(",",l.stream().map(Json::write).toList())+"]";
        if (v instanceof Boolean) return v.toString();
        if (v instanceof Number) {
            String n=v.toString();
            if (!n.matches("-?(0|[1-9][0-9]*)(\\.[0-9]+)?([eE][+-]?[0-9]+)?")) throw new IllegalArgumentException();
            return n;
        }
        throw new IllegalArgumentException();
    }
}
