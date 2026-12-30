import java.util.ArrayList;
import java.util.Date;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

// Clock probe: every customary "now" call, as milliseconds since 1970 (UTC).
public class Function {
    // Read when the class starts: nothing from the build may be kept here.
    static final long EARLY = System.currentTimeMillis();

    public static Object main(Map<String, Object> params) {
        List<Object> dates = new ArrayList<>();
        dates.add((double) System.currentTimeMillis());
        dates.add((double) new Date().getTime());
        // The local offset from UTC is zero.
        dates.add((double) (System.currentTimeMillis() - new Date().getTimezoneOffset() * 60000L));
        long start = System.nanoTime();
        System.out.println("tick"); // The test's host takes 30 ms to accept this line.
        List<Object> steady = new ArrayList<>();
        steady.add(0.0);
        for (int i = 0; i < 20; i++) {
            steady.add((System.nanoTime() - start) / 1e6);
        }
        Map<String, Object> result = new LinkedHashMap<>();
        result.put("dates", dates);
        result.put("steady", steady);
        result.put("early", (double) EARLY);
        return result;
    }
}
