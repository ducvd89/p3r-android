package dev.p3r;

import java.util.ArrayList;
import java.util.List;

/** The text Java and Rust exchange: one record a line, fields split by TAB, with TAB, newline and backslash escaped. */
public final class Wire {
    private Wire() {}

    public static String record(Object... fields) {
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < fields.length; i++) {
            if (i > 0) out.append('\t');
            Object f = fields[i];
            if (f == null) continue;
            if (f instanceof Boolean) {
                out.append((Boolean) f ? '1' : '0');
                continue;
            }
            String s = f.toString();
            for (int k = 0; k < s.length(); k++) {
                char c = s.charAt(k);
                if (c == '\\') out.append("\\\\");
                else if (c == '\t') out.append("\\t");
                else if (c == '\n') out.append("\\n");
                else out.append(c);
            }
        }
        return out.toString();
    }

    /** The records of a text, each as its fields; empty for null or "". */
    public static List<String[]> read(String text) {
        List<String[]> out = new ArrayList<>();
        if (text == null) return out;
        for (String line : text.split("\n", -1)) {
            if (line.isEmpty()) continue;
            String[] fields = line.split("\t", -1);
            for (int i = 0; i < fields.length; i++) fields[i] = unescape(fields[i]);
            out.add(fields);
        }
        return out;
    }

    private static String unescape(String s) {
        if (s.indexOf('\\') < 0) return s;
        StringBuilder out = new StringBuilder(s.length());
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c != '\\' || i + 1 == s.length()) {
                out.append(c);
                continue;
            }
            char next = s.charAt(++i);
            out.append(next == 't' ? '\t' : next == 'n' ? '\n' : next);
        }
        return out.toString();
    }
}
