package dev.nxnative.android;

import java.io.File;
import java.io.IOException;

/**
 * Whether a game's file is there, for code outside this package (the builds: dev.peanuts.build). A .nup picked with the system file picker without All files
 * access has a stand-in path where nothing exists (PickedPath): it is there when it opens through the picker's permission (Nup.opener, PickedNup), not when
 * File.exists says so. Every other file or folder: File.exists.
 */
public final class GameFiles {
    private GameFiles() {}

    /** f is there: a picked .nup that opens, or anything else that exists */
    public static boolean present(File f) {
        if (f == null) return false;
        Nup.Opener o = Nup.opener;
        if (o == null || !o.owns(f)) return f.exists();
        try (Nup.Source s = o.open(f)) { return true; }
        catch (IOException e) { return false; }
    }

    /** f is a picked .nup (its path is a stand-in: read it through the picker's permission, never by its path) */
    public static boolean picked(File f) { return Nup.picked(f); }
}
