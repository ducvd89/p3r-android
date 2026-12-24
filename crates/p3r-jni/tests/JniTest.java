import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

public class JniTest {
    static native String run(String text, String[] texts, byte[] bytes, Object[] numbers, ByteBuffer buffer);

    static volatile String noted = "";

    static final class Trouble extends Exception {
        Trouble(String why) { super(why); }
    }

    static final class Net {
        int size(int n) { return n + 1; }
        long total(long n) { return n + 1; }
        boolean full() { return true; }
        String word() { return "net"; }
        int trouble() throws Trouble { throw new Trouble("Slow"); }
    }

    static String echo(String text, byte[] bytes, int[] ints, boolean flag, int i, long j, float f) {
        return text + " " + new String(bytes, java.nio.charset.StandardCharsets.UTF_8) + " " + Arrays.toString(ints) + " " + flag + " " + i + " " + j + " " + f;
    }

    static boolean yes() { return true; }

    static int twice(int i) { return 2 * i; }

    static void fail() { throw new IllegalStateException("thrown on purpose"); }

    static void note() { noted = Thread.currentThread().getName(); }

    private static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
    }

    public static void main(String[] args) {
        System.load(args[0]);
        int[] ints = {5, -6, 7};
        float[] floats = {1.5f, -2f};
        long[] longs = {0, 0};
        List<String> list = new ArrayList<>(List.of("x"));
        ByteBuffer buffer = ByteBuffer.allocateDirect(4);
        String failed = run("\u00dcn\u00ef\ud83d\ude00\u0000!", new String[] {"a", null, "\u00dcn\u00ef\ud83d\ude00"}, new byte[] {1, 2, -1},
                new Object[] {ints, floats, longs, list, new Net()}, buffer);
        check(failed.isEmpty(), failed);
        check(floats[0] == 4f && floats[1] == 5f, "floats written");
        check(longs[0] == Long.MIN_VALUE && longs[1] == 3, "longs written");
        check(buffer.get(0) == 42, "buffer written");
        check(noted.equals("jnitest"), "attached thread: " + noted);
        check(list.isEmpty(), "instance call");
        System.out.println("JniTest: OK");
    }
}
