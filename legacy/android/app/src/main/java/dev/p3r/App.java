package dev.p3r;

import android.app.Application;

public final class App extends Application {
    @Override
    public void onCreate() {
        super.onCreate();
        if (getProcessName().endsWith(":game")) ExitRecord.watch(this);
    }
}
