package dev.p3r;

import java.io.File;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/** The tools' argument lists (crates/p3r-pack cli.rs). */
final class Commands {
    private static final String SPIRV_TOOLS = "libSPIRV-Tools-shared.so";

    private Commands() {}

    /** fd is a picked file's descriptor, or -1 for a file read by its path. */
    static List<String> prepare(File game, File profile, File plans, File pack, File work, String version, String commit, int fd) {
        List<String> a = new ArrayList<>(Arrays.asList("prepare", game.getPath(), "--profile", profile.getPath(), "--plans", plans.getPath(), "--out", pack.getPath(),
                "--cache", work.getPath(), "--made-by", "app " + version, "--packer", commit, "--spirv-tools", SPIRV_TOOLS));
        return fd < 0 ? a : withFd(a, fd);
    }

    static List<String> live(File pack, File captures, File work, File profile) {
        return Arrays.asList("live", pack.getPath(), captures.getPath(), work.getPath(), "--profile", profile.getPath(), "--spirv-tools", SPIRV_TOOLS);
    }

    static List<String> enemies(File pack, File game, String lang, int fd) {
        List<String> a = new ArrayList<>(Arrays.asList("enemies", pack.getPath(), game.getPath(), lang));
        return fd < 0 ? a : withFd(a, fd);
    }

    static List<String> map(File pack, File game, File translations, int fd) {
        List<String> a = new ArrayList<>(Arrays.asList("map", pack.getPath(), game.getPath(), translations.getPath()));
        return fd < 0 ? a : withFd(a, fd);
    }

    private static List<String> withFd(List<String> a, int fd) {
        a.add("--fd");
        a.add(Integer.toString(fd));
        return a;
    }
}
