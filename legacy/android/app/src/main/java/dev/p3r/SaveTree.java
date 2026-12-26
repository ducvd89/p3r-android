package dev.p3r;

import android.content.ContentResolver;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;

import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;

/** A folder the player picked, through Android's documents: the app needs no other access to the storage. */
final class SaveTree implements FolderWire {
    private static final int LARGEST = 64 << 20;

    private final ContentResolver files;
    private final Uri tree;
    /** Each path's document, as the last listing gave it. */
    private final Map<String, String> ids = new HashMap<>();
    private String why = "";

    SaveTree(Context c, Uri tree) {
        files = c.getContentResolver();
        this.tree = tree;
        ids.put("", DocumentsContract.getTreeDocumentId(tree));
    }

    /** The picked folder's name; null when it cannot be reached. */
    String name() {
        try {
            return nameOf(uri(""));
        } catch (IOException | RuntimeException e) {
            return null;
        }
    }

    private interface Work<T> {
        T run() throws IOException;
    }

    private <T> T tried(Work<T> work) {
        try {
            return work.run();
        } catch (SecurityException e) {
            why = "the app may no longer use the folder";
        } catch (IOException | RuntimeException e) {
            why = "the folder cannot be reached" + (e.getMessage() == null ? "" : " (" + e.getMessage() + ")");
        }
        return null;
    }

    private Uri uri(String path) throws IOException {
        String id = ids.get(path);
        if (id == null) throw new FileNotFoundException(path);
        return DocumentsContract.buildDocumentUriUsingTree(tree, id);
    }

    private String nameOf(Uri document) throws IOException {
        try (Cursor c = files.query(document, new String[] {Document.COLUMN_DISPLAY_NAME}, null, null, null)) {
            if (c == null || !c.moveToFirst()) throw new FileNotFoundException("no answer");
            return c.getString(0);
        }
    }

    private static String parent(String path) {
        int cut = path.lastIndexOf('/');
        return cut < 0 ? "" : path.substring(0, cut);
    }

    private static String in(String dir, String name) {
        return dir.isEmpty() ? name : dir + "/" + name;
    }

    @Override
    public byte[] list(String dir) {
        return tried(() -> {
            String id = ids.get(dir);
            if (id == null) return "-".getBytes(StandardCharsets.UTF_8);
            ids.keySet().removeIf(p -> !p.isEmpty() && parent(p).equals(dir));
            StringBuilder out = new StringBuilder();
            String[] columns = {Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE, Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED};
            try (Cursor c = files.query(DocumentsContract.buildChildDocumentsUriUsingTree(tree, id), columns, null, null, null)) {
                if (c == null) throw new FileNotFoundException("no answer");
                while (c.moveToNext()) {
                    String name = c.getString(1);
                    ids.put(in(dir, name), c.getString(0));
                    boolean folder = Document.MIME_TYPE_DIR.equals(c.getString(2));
                    out.append(folder ? Wire.record(name) : Wire.record(name, c.getLong(3), c.getLong(4))).append('\n');
                }
            }
            return out.toString().getBytes(StandardCharsets.UTF_8);
        });
    }

    @Override
    public byte[] read(String path) {
        return tried(() -> {
            try (InputStream in = files.openInputStream(uri(path))) {
                if (in == null) throw new FileNotFoundException(path);
                byte[] data = in.readNBytes(LARGEST + 1);
                if (data.length > LARGEST) throw new IOException(path + " is too large for a save");
                return data;
            }
        });
    }

    @Override
    public boolean write(String path, byte[] data) {
        return tried(() -> {
            if (!ids.containsKey(path)) make(path, "application/octet-stream");
            try (ParcelFileDescriptor p = files.openFileDescriptor(uri(path), "wt")) {
                if (p == null) throw new FileNotFoundException(path);
                try (FileOutputStream out = new FileOutputStream(p.getFileDescriptor())) {
                    out.write(data);
                    out.getFD().sync();
                }
            }
            return true;
        }) != null;
    }

    @Override
    public boolean makeDir(String path) {
        return tried(() -> make(path, Document.MIME_TYPE_DIR)) != null;
    }

    private Uri make(String path, String type) throws IOException {
        String name = path.substring(path.lastIndexOf('/') + 1);
        Uri made = DocumentsContract.createDocument(files, uri(parent(path)), type, name);
        if (made == null) throw new IOException(name + " cannot be made");
        String got = nameOf(made);
        if (!got.equals(name)) {
            DocumentsContract.deleteDocument(files, made);
            throw new IOException("a file has to be named " + name + " there, not " + got);
        }
        ids.put(path, DocumentsContract.getDocumentId(made));
        return made;
    }

    @Override
    public boolean remove(String path) {
        return tried(() -> {
            if (!DocumentsContract.deleteDocument(files, uri(path))) throw new IOException(path + " cannot be removed");
            ids.remove(path);
            return true;
        }) != null;
    }

    @Override
    public boolean rename(String path, String name) {
        return tried(() -> {
            Uri now = DocumentsContract.renameDocument(files, uri(path), name);
            // null: the document kept its address
            if (now == null) now = uri(path);
            ids.remove(path);
            if (!nameOf(now).equals(name)) throw new IOException(name + " cannot get its name");
            ids.put(in(parent(path), name), DocumentsContract.getDocumentId(now));
            return true;
        }) != null;
    }

    @Override
    public String why() {
        return why;
    }
}
