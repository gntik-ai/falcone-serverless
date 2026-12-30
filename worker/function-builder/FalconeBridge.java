// Trusted compiler input, compiled next to the user's Function class. TeaVM exports handle().
// No ambient file, network, environment or clock API is offered to the Function.
import java.io.OutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import org.teavm.jso.JSBody;
import org.teavm.jso.JSExport;

public final class FalconeBridge {
    private static final int MAX_DEPTH = 256;
    // One pair for the life of the instance: a Function may keep System.out or System.err, or wrap
    // them, in a field and write through it on a later call.
    private static final LogStream OUT = new LogStream(false);
    private static final LogStream ERR = new LogStream(true);

    public static void main(String[] args) {
    }

    /** Replies "R" + JSON result, or "E" + exception class name + newline + message. */
    @JSExport
    public static String handle(String input) {
        try {
            // Set on every call: the previous one may have redirected them.
            System.setOut(OUT);
            System.setErr(ERR);
            Object params = new Reader(input).value();
            if (!(params instanceof Map)) {
                throw new IllegalArgumentException("input must be a JSON object");
            }
            @SuppressWarnings("unchecked")
            Object result = Function.main((Map<String, Object>) params);
            StringBuilder json = new StringBuilder("R");
            write(json, result, 0);
            return json.toString();
        } catch (Throwable error) {
            String message = error.getMessage();
            // The log-only wrapper cuts "name: message" to 2 KiB; this only bounds the copy.
            if (message != null && message.length() > 2048) {
                message = message.substring(0, 2048);
            }
            return "E" + error.getClass().getName() + "\n" + message;
        } finally {
            OUT.finish();
            ERR.finish();
        }
    }

    // Splits in the engine's own string code, which costs far less than a loop in Java. A line longer
    // than the whole log allowance is handed on in pieces: the console cuts it and reports that.
    @JSBody(params = {"pending", "text", "failure"}, script = "var parts = (pending + text).split('\\n');"
            + "var rest = parts.pop();"
            + "var write = failure ? console.error : console.log;"
            + "for (var i = 0; i < parts.length; i++) write(parts[i].slice(0, 16400));"
            + "if (rest.length > 16400) { write(rest.slice(0, 16400)); rest = ''; }"
            + "return rest;")
    private static native String lines(String pending, String text, boolean failure);

    @JSBody(params = {"line", "failure"}, script = "(failure ? console.error : console.log)(line);")
    private static native void line(String line, boolean failure);

    /**
     * Collects characters, one line at a time. Text never goes through a charset encoder: TeaVM's
     * costs thousands of instructions per character on an engine without a JIT. printf, format and
     * append reach these methods too.
     */
    private static final class LogStream extends PrintStream {
        private final boolean failure;
        private String pending = "";

        LogStream(boolean failure) {
            super(new OutputStream() {
                @Override
                public void write(int value) {
                }
            });
            this.failure = failure;
        }

        private void text(String text) {
            pending = lines(pending, text, failure);
        }

        /** A single raw byte is taken as one Latin-1 character; byte arrays are decoded as UTF-8. */
        @Override
        public void write(int value) {
            text(String.valueOf((char) (value & 0xff)));
        }

        @Override
        public void write(byte[] bytes, int offset, int length) {
            text(new String(bytes, offset, length, StandardCharsets.UTF_8));
        }

        @Override
        public void print(String value) {
            text(String.valueOf(value));
        }

        @Override
        public void print(Object value) {
            text(String.valueOf(value));
        }

        @Override
        public void print(boolean value) {
            text(String.valueOf(value));
        }

        @Override
        public void print(char value) {
            text(String.valueOf(value));
        }

        @Override
        public void print(char[] value) {
            text(String.valueOf(value));
        }

        @Override
        public void print(int value) {
            text(String.valueOf(value));
        }

        @Override
        public void print(long value) {
            text(String.valueOf(value));
        }

        @Override
        public void print(float value) {
            text(String.valueOf(value));
        }

        @Override
        public void print(double value) {
            text(String.valueOf(value));
        }

        @Override
        public void println() {
            text("\n");
        }

        @Override
        public void println(String value) {
            print(value);
            println();
        }

        @Override
        public void println(Object value) {
            print(value);
            println();
        }

        @Override
        public void println(boolean value) {
            print(value);
            println();
        }

        @Override
        public void println(char value) {
            print(value);
            println();
        }

        @Override
        public void println(char[] value) {
            print(value);
            println();
        }

        @Override
        public void println(int value) {
            print(value);
            println();
        }

        @Override
        public void println(long value) {
            print(value);
            println();
        }

        @Override
        public void println(float value) {
            print(value);
            println();
        }

        @Override
        public void println(double value) {
            print(value);
            println();
        }

        @Override
        public PrintStream append(char value) {
            print(value);
            return this;
        }

        @Override
        public PrintStream append(CharSequence value) {
            text(String.valueOf(value));
            return this;
        }

        @Override
        public PrintStream append(CharSequence value, int start, int end) {
            text(String.valueOf(value).substring(start, end));
            return this;
        }

        @Override
        public void flush() {
        }

        void finish() {
            if (!pending.isEmpty()) {
                line(pending, failure);
                pending = "";
            }
        }
    }

    static Object parse(String text) { return new Reader(text).value(); }
    static String json(Object value) {
        StringBuilder text = new StringBuilder();
        write(text, value, 0);
        return text.toString();
    }

    private static void write(StringBuilder out, Object value, int depth) {
        if (depth > MAX_DEPTH) {
            throw new IllegalStateException("invalid handler result: nested too deeply");
        }
        if (value == null || value instanceof Boolean) {
            out.append(String.valueOf(value));
        } else if (value instanceof String) {
            quote(out, (String) value);
        } else if (value instanceof Double || value instanceof Float) {
            double number = ((Number) value).doubleValue();
            if (Double.isNaN(number) || Double.isInfinite(number)) {
                throw new IllegalStateException("invalid handler result: not a finite number");
            }
            if (number == Math.rint(number) && Math.abs(number) < 1e15) {
                out.append((long) number);
            } else {
                out.append(number);
            }
        } else if (value instanceof Integer || value instanceof Long || value instanceof Short
                || value instanceof Byte) {
            out.append(((Number) value).longValue());
        } else if (value instanceof Map) {
            out.append('{');
            String separator = "";
            for (Map.Entry<?, ?> entry : ((Map<?, ?>) value).entrySet()) {
                if (!(entry.getKey() instanceof String)) {
                    throw new IllegalStateException("invalid handler result: map key is not a String");
                }
                out.append(separator);
                quote(out, (String) entry.getKey());
                out.append(':');
                write(out, entry.getValue(), depth + 1);
                separator = ",";
            }
            out.append('}');
        } else if (value instanceof List) {
            out.append('[');
            Iterator<?> items = ((List<?>) value).iterator();
            while (items.hasNext()) {
                write(out, items.next(), depth + 1);
                if (items.hasNext()) {
                    out.append(',');
                }
            }
            out.append(']');
        } else {
            throw new IllegalStateException("invalid handler result: " + value.getClass().getName());
        }
    }

    private static void quote(StringBuilder out, String text) {
        out.append('"');
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (c == '"' || c == '\\') {
                out.append('\\').append(c);
            } else if (c < 0x20) {
                String hex = Integer.toHexString(c);
                out.append("\\u").append("0000", hex.length(), 4).append(hex);
            } else {
                out.append(c);
            }
        }
        out.append('"');
    }

    /** Reads the text JSON.stringify produced, so it is already well-formed JSON. */
    private static final class Reader {
        private final String text;
        private int at;
        private int depth;

        Reader(String text) {
            this.text = text;
        }

        Object value() {
            char c = text.charAt(at);
            if (c == '"') {
                return string();
            }
            if (c == '{' || c == '[') {
                if (++depth > MAX_DEPTH) {
                    throw new IllegalArgumentException("input is nested too deeply");
                }
                Object nested = c == '{' ? object() : array();
                depth--;
                return nested;
            }
            if (text.startsWith("null", at)) {
                at += 4;
                return null;
            }
            if (text.startsWith("true", at)) {
                at += 4;
                return Boolean.TRUE;
            }
            if (text.startsWith("false", at)) {
                at += 5;
                return Boolean.FALSE;
            }
            int start = at;
            while (at < text.length() && "+-.0123456789eE".indexOf(text.charAt(at)) >= 0) {
                at++;
            }
            return Double.valueOf(text.substring(start, at));
        }

        private Map<String, Object> object() {
            Map<String, Object> map = new LinkedHashMap<>();
            at++;
            while (text.charAt(at) != '}') {
                String key = string();
                at++;
                map.put(key, value());
                if (text.charAt(at) == ',') {
                    at++;
                }
            }
            at++;
            return map;
        }

        private List<Object> array() {
            List<Object> list = new ArrayList<>();
            at++;
            while (text.charAt(at) != ']') {
                list.add(value());
                if (text.charAt(at) == ',') {
                    at++;
                }
            }
            at++;
            return list;
        }

        private String string() {
            StringBuilder out = new StringBuilder();
            at++;
            while (true) {
                char c = text.charAt(at++);
                if (c == '"') {
                    return out.toString();
                }
                if (c != '\\') {
                    out.append(c);
                    continue;
                }
                char escape = text.charAt(at++);
                switch (escape) {
                    case 'n' -> out.append('\n');
                    case 't' -> out.append('\t');
                    case 'r' -> out.append('\r');
                    case 'b' -> out.append('\b');
                    case 'f' -> out.append('\f');
                    case 'u' -> {
                        out.append((char) Integer.parseInt(text.substring(at, at + 4), 16));
                        at += 4;
                    }
                    default -> out.append(escape);
                }
            }
        }
    }
}
