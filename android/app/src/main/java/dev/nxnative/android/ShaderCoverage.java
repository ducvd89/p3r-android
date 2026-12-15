package dev.nxnative.android;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.RandomAccessFile;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.TreeSet;

/**
 * PEANUTS: the shaders this APK prepares for a game with a selected set (the profile's shader_seen.tsv and the pixel shaders paired with them: build.gradle
 * shaderKeysOf, shipped as the class-path resource shaderkeys/&lt;title ID&gt;.keys) against those the pack's libraries hold (shaders/v-&lt;V&gt;/dmsh_vk.lib and
 * shaders/live/*.lib, which the game loads too). The library's stamp (inputs.tsv) names the profile's shader inputs, which do not cover shader_seen.tsv: an app
 * update that adds shaders to the set kept the older library as current, and the game met the added shaders only while playing (built live, with a hitch).
 * Now such a library is a library problem (Pack.libraryProblem): the launcher offers Prepare's shaders step alone (the code is kept), and that step keeps the
 * older library's shaders (dm/peanuts/reuse/shader_reuse.py) and translates only the missing ones.
 * <p>
 * A key the game file cannot give (a failed translation, a shader a dump lacks) would ask for Prepare at every start: shaders/v-&lt;V&gt;/coverage.tsv records the set
 * (its digest) and the library (size and time) when the launcher first asked; once the library was written again for that set, the keys still missing are
 * taken as they are, until the set or the library changes.
 */
final class ShaderCoverage {
    private ShaderCoverage() {}

    static final String MARK = "coverage.tsv";
    static final int MAGIC = 0x4B56534D, FORMAT = 1, ENTRY = 64;   // dmsh_abi_vk.h: DMSH_VK_LIB_MAGIC, DMSH_VK_LIB_VERSION, sizeof(dmsh_vk_entry)

    private static final Map<String, Set<String>> WANT = new HashMap<>();
    private static final Map<String, Object[]> HAVE = new HashMap<>();   // a library's path → {size, time, its keys}

    /** The keys this APK prepares for the game, null when it ships no list (a profile without a selected set: every shader of its map) */
    static synchronized Set<String> expected(String titleId) {
        if (WANT.containsKey(titleId)) return WANT.get(titleId);
        Set<String> keys = null;
        try (InputStream in = ShaderCoverage.class.getResourceAsStream("/shaderkeys/" + titleId + ".keys")) {
            if (in != null) keys = parseKeys(new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8)).lines().iterator());
        } catch (IOException e) { keys = null; }
        WANT.put(titleId, keys);
        return keys;
    }

    static Set<String> parseKeys(java.util.Iterator<String> lines) {
        Set<String> keys = new TreeSet<>();
        while (lines.hasNext()) {
            String l = lines.next().trim();
            if (l.length() >= 16 && l.substring(0, 16).matches("[0-9a-f]{16}")) keys.add(l.substring(0, 16));
        }
        return keys;
    }

    /** The shader keys a library holds (its entry table: count at byte 72, offset at 76, each entry's first 8 bytes its key), as vk_android_delta.Library reads them */
    static synchronized Set<String> keysOf(File lib) throws IOException {
        long size = lib.length(), time = lib.lastModified();
        Object[] c = HAVE.get(lib.getPath());
        if (c != null && (Long) c[0] == size && (Long) c[1] == time) { @SuppressWarnings("unchecked") Set<String> k = (Set<String>) c[2]; return k; }
        Set<String> keys = new HashSet<>();
        try (RandomAccessFile r = new RandomAccessFile(lib, "r")) {
            byte[] h = new byte[80];
            r.readFully(h);
            ByteBuffer b = ByteBuffer.wrap(h).order(ByteOrder.LITTLE_ENDIAN);
            if (b.getInt(0) != MAGIC || b.getInt(4) != FORMAT) throw new IOException(lib + ": not a shader library");
            long ne = b.getInt(72) & 0xffffffffL, eo = b.getInt(76) & 0xffffffffL;
            if (ne > 10_000_000L || eo + ne * ENTRY > size) throw new IOException(lib + ": its entry table is out of the file");
            byte[] t = new byte[(int) (ne * ENTRY)];
            r.seek(eo);
            r.readFully(t);
            ByteBuffer e = ByteBuffer.wrap(t).order(ByteOrder.LITTLE_ENDIAN);
            for (int i = 0; i < ne; i++) keys.add(String.format(Locale.ROOT, "%016x", e.getLong(i * ENTRY)));
        }
        keys = Collections.unmodifiableSet(keys);
        HAVE.put(lib.getPath(), new Object[] {size, time, keys});
        return keys;
    }

    /** The keys of expected that neither lib nor a library in the pack's shaders/live holds, sorted */
    static List<String> missing(File dir, File lib, Set<String> expected) throws IOException {
        Set<String> have = new HashSet<>(keysOf(lib));
        File[] lives = new File(dir, "shaders/live").listFiles((d, n) -> n.endsWith(".lib"));
        if (lives != null) for (File f : lives) {
            try { have.addAll(keysOf(f)); } catch (IOException e) { /* a live library being written or broken: its keys count as missing */ }
        }
        List<String> out = new ArrayList<>();
        for (String k : expected) if (!have.contains(k)) out.add(k);
        return out;
    }

    static String digest(Set<String> keys) {
        try {
            MessageDigest md = MessageDigest.getInstance("SHA-256");
            for (String k : keys) md.update((k + "\n").getBytes(StandardCharsets.US_ASCII));
            StringBuilder s = new StringBuilder();
            for (byte x : md.digest()) s.append(String.format(Locale.ROOT, "%02x", x));
            return s.substring(0, 16);
        } catch (NoSuchAlgorithmException e) { throw new IllegalStateException(e); }
    }

    /** null when the pack's libraries hold every shader this APK prepares for the game (or the missing ones were taken as they are), else why in a sentence */
    static String problem(File dir, String titleId, File lib) {
        Set<String> want = expected(titleId);
        if (want == null || want.isEmpty()) return null;
        List<String> miss;
        try { miss = missing(dir, lib, want); } catch (IOException e) { return null; }   // a library that cannot be read: the game's own check says so
        if (miss.isEmpty()) return null;
        String set = digest(want), sig = lib.length() + ":" + lib.lastModified();
        File mark = new File(lib.getParentFile(), MARK);
        Map<String, String> m = read(mark);
        boolean sameSet = set.equals(m.get("set"));
        if (sameSet && "taken".equals(m.get("state")) && sig.equals(m.get("library"))) return null;
        if (sameSet && "asked".equals(m.get("state")) && !sig.equals(m.get("library"))) {   // the library was made again for this set: what it still lacks cannot be made
            write(mark, set, sig, "taken", miss.size());
            return null;
        }
        if (!(sameSet && "asked".equals(m.get("state")))) write(mark, set, sig, "asked", miss.size());
        return String.format(Locale.ROOT, "This app version prepares %,d shaders for the game; the pack's shader library lacks %,d of them (%s%s): preparing makes only those, "
                + "keeping the ones already made.", want.size(), miss.size(), miss.get(0), miss.size() > 1 ? ", …" : "");
    }

    static Map<String, String> read(File f) {
        Map<String, String> m = new LinkedHashMap<>();
        try {
            for (String l : Files.readAllLines(f.toPath(), StandardCharsets.UTF_8)) {
                int t = l.indexOf('\t');
                if (t > 0 && !l.startsWith("#")) m.put(l.substring(0, t), l.substring(t + 1).trim());
            }
        } catch (IOException e) { /* none yet */ }
        return m;
    }

    static void write(File f, String set, String sig, String state, int missing) {
        String text = "# the launcher's check of this library against the shaders the app prepares (dev.nxnative.android.ShaderCoverage)\n"
                + "set\t" + set + "\nlibrary\t" + sig + "\nstate\t" + state + "\nmissing\t" + missing + "\n";
        try { Files.write(f.toPath(), text.getBytes(StandardCharsets.UTF_8)); } catch (IOException e) { /* a read-only pack: asked again next time */ }
    }
}
