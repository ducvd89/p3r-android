package dev.p3r;

import android.content.Context;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Log;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.util.Arrays;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * The Steam sign-in of a player who chose to stay signed in: encrypted with a key that never leaves this phone's key store, in a folder
 * that no backup takes. Without that choice it is only in memory.
 */
final class SteamLogin {
    private static final String KEY = "steam-login", STORE = "AndroidKeyStore", WAY = "AES/GCM/NoPadding";
    private static final int IV = 12;

    final String account, token;

    SteamLogin(String account, String token) {
        this.account = account;
        this.token = token;
    }

    private static File file(Context c) {
        return new File(c.getNoBackupFilesDir(), "steam-login");
    }

    static boolean stored(Context c) {
        return file(c).isFile();
    }

    /** False: it could not be kept, and the player signs in again next time. */
    boolean keep(Context c) {
        try {
            KeyGenerator g = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE);
            g.init(new KeyGenParameterSpec.Builder(KEY, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).setKeySize(256).build());
            Cipher cipher = Cipher.getInstance(WAY);
            cipher.init(Cipher.ENCRYPT_MODE, g.generateKey());
            byte[] secret = cipher.doFinal((account + "\n" + token).getBytes(StandardCharsets.UTF_8)), iv = cipher.getIV();
            if (iv.length != IV) throw new GeneralSecurityException();
            byte[] all = Arrays.copyOf(iv, IV + secret.length);
            System.arraycopy(secret, 0, all, IV, secret.length);
            Files.write(file(c).toPath(), all);
            return true;
        } catch (GeneralSecurityException | IOException | RuntimeException e) {
            Log.w("p3r", "steam: the sign-in is not kept: " + e.getClass().getSimpleName());
            forget(c);
            return false;
        }
    }

    /** null: none, or one that can no longer be read, which is then gone. */
    static SteamLogin read(Context c) {
        if (!stored(c)) return null;
        try {
            byte[] all = Files.readAllBytes(file(c).toPath());
            KeyStore store = KeyStore.getInstance(STORE);
            store.load(null);
            Cipher cipher = Cipher.getInstance(WAY);
            cipher.init(Cipher.DECRYPT_MODE, (SecretKey) store.getKey(KEY, null), new GCMParameterSpec(128, all, 0, IV));
            String[] f = new String(cipher.doFinal(all, IV, all.length - IV), StandardCharsets.UTF_8).split("\n", 2);
            return new SteamLogin(f[0], f[1]);
        } catch (GeneralSecurityException | IOException | RuntimeException e) {
            Log.w("p3r", "steam: the kept sign-in cannot be read: " + e.getClass().getSimpleName());
            forget(c);
            return null;
        }
    }

    static void forget(Context c) {
        file(c).delete();
        try {
            KeyStore store = KeyStore.getInstance(STORE);
            store.load(null);
            store.deleteEntry(KEY);
        } catch (GeneralSecurityException | IOException | RuntimeException e) {
            Log.w("p3r", "steam: " + e.getClass().getSimpleName());
        }
    }
}
