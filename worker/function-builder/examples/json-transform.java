import java.io.PrintStream;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

// Beta example: the JSON transformation of the other profiles; the modes exercise errors and logs.
public class Function {
    record Item(String name, double price, double quantity) {}

    // Kept from the first call and written through on later ones.
    static final PrintStream OUT = System.out;
    static final PrintStream ERR = System.err;

    public static Object main(Map<String, Object> params) {
        String mode = String.valueOf(params.get("mode"));
        switch (mode) {
            case "error" -> {
                System.out.println("before error");
                throw new IllegalArgumentException("bad input");
            }
            case "long-error" -> throw new IllegalStateException("é".repeat(3000));
            case "log-lines" -> {
                for (int i = 0; i < 250; i++) {
                    System.out.println("y");
                }
                return 1;
            }
            case "log-bytes" -> {
                System.out.print("é".repeat(10000));
                return 2;
            }
            case "prints" -> {
                System.out.print("head");
                System.out.println("tail");
                System.err.println("error stream");
                System.out.print(String.format("%d end", 3));
                return 3;
            }
            case "saved" -> {
                OUT.print("saved out");
                ERR.print("saved err");
                return 4;
            }
            case "echo" -> {
                return params.get("value");
            }
            default -> {
            }
        }
        List<Item> items = new ArrayList<>();
        for (Object entry : (List<?>) params.get("items")) {
            Map<?, ?> fields = (Map<?, ?>) entry;
            items.add(new Item((String) fields.get("name"), (Double) fields.get("price"),
                    (Double) fields.get("quantity")));
        }
        System.out.println("items " + items.size());
        Map<String, Object> result = new LinkedHashMap<>();
        result.put("count", items.size());
        result.put("total", items.stream().mapToDouble(item -> item.price() * item.quantity()).sum());
        result.put("names", items.stream().map(item -> item.name().toUpperCase()).sorted().toList());
        return result;
    }
}
