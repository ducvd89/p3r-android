//! Why an update did not go on, in the player's words: what did not finish, what is left as it was, and what to do next.

use std::fmt;

/// What the player can do about it: the page's main button.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Next {
    /// Try the same step again.
    Retry,
    /// Start the download from its beginning.
    Again,
    /// Get the APK from the release page in the browser.
    Page,
    /// Android's storage settings.
    Storage,
    /// Download although the network is metered.
    Anyway,
}

/// Why it did not go on, with the sentence the player reads and the button that follows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Why {
    Offline,
    CheckOffline,
    Slow,
    Secure,
    Host,
    Busy,
    Server,
    Gone,
    List,
    Metered,
    NoSpace,
    NotWritten,
    Mismatch,
    NoChecksum,
    TooBig,
    Cancelled,
    OtherApp,
    OtherSigner,
    Older,
    Android,
    NotAllowed,
    Aborted,
    Blocked,
    Conflict,
    Invalid,
    Timeout,
    Installer,
}

impl Why {
    /// The heading of the page.
    pub fn title(self) -> &'static str {
        match self {
            Why::Offline | Why::CheckOffline => "No internet",
            Why::Slow => "GitHub did not answer",
            Why::Secure => "No secure connection",
            Why::Host => "This network sent the download somewhere else",
            Why::Busy => "GitHub limits downloads from this network",
            Why::Server => "GitHub has a problem",
            Why::Gone => "This version is not there any more",
            Why::List => "The answer could not be read",
            Why::Metered => "This network may cost money",
            Why::NoSpace => "Not enough space",
            Why::NotWritten => "The download could not be saved",
            Why::Mismatch => "The download is damaged",
            Why::NoChecksum => "This release cannot be checked",
            Why::TooBig => "This release is too big",
            Why::Cancelled => "Download stopped",
            Why::OtherApp => "This is not P3R-Android",
            Why::OtherSigner => "Signed by someone else",
            Why::Older => "This is not newer",
            Why::Android => "This version does not run here",
            Why::NotAllowed => "Installing is not allowed yet",
            Why::Aborted => "Not installed",
            Why::Blocked => "Android blocked the installation",
            Why::Conflict => "It does not fit the installed app",
            Why::Invalid => "Android could not read the file",
            Why::Timeout => "Android did not finish in time",
            Why::Installer => "Not installed",
        }
    }

    /// The sentence for the player, with a number or a time where one is known.
    pub fn text(self) -> &'static str {
        match self {
            Why::Offline => "The download goes on where it stopped when you are online again.",
            Why::CheckOffline => "The app could not ask GitHub for a newer version. Connect, then check again.",
            Why::Slow => "The connection is too slow or GitHub is busy. The download goes on where it stopped.",
            Why::Secure => "Open a page in the browser first: the Wi-Fi may want a sign-in. Check the date and time of this device too.",
            Why::Host => "Nothing was taken from there. The Wi-Fi may want a sign-in: open a page in the browser, then try again.",
            Why::Busy => "Try again later, or use another network.",
            Why::Server => "What is downloaded so far is kept. Try again in a few minutes.",
            Why::Gone => "Check for updates again, or open the release page.",
            Why::List => "This network may have answered in GitHub's place, for example a Wi-Fi sign-in. Open a page in the browser, then check again.",
            Why::Metered => "Nothing of the download is lost. Connect to Wi-Fi and go on, or download now.",
            Why::NoSpace => "Free up space, then go on.",
            Why::NotWritten => "Restart the device if this comes again.",
            Why::Mismatch => "It is not the file the release lists, so it was deleted and not installed.",
            Why::NoChecksum => "It lists no checksum, so the app does not install it. Get it from the release page.",
            Why::TooBig => "The app downloads up to 1 GB. Get it from the release page.",
            Why::Cancelled => "What is downloaded so far is kept.",
            Why::OtherApp => "The file is another app, so it was not installed.",
            Why::OtherSigner => "This file does not have the key this app was signed with, so it was not installed. Your app and your saves are as they were.",
            Why::Older => "Android does not install an older version over a newer one. Your app stays as it is.",
            Why::Android => "It needs a newer Android version or another device. Your app stays as it is.",
            Why::NotAllowed => "Android asks once: allow P3R-Android to install apps. The download is kept.",
            Why::Aborted => "You or Android closed the question. The download is kept, so you can install it any time.",
            Why::Blocked => "Play Protect, another security app or the owner of this device stopped it. The download is kept.",
            Why::Conflict => "Your app and your saves are as they were. Do not uninstall the app to get around this: that can delete them. Report it on the release page.",
            Why::Invalid => "It was not installed. Download it again.",
            Why::Timeout => "The download is kept. Try again.",
            Why::Installer => "Android gave no reason. The download is kept. Try again, or restart the device first.",
        }
    }

    pub fn next(self) -> Next {
        match self {
            Why::Gone | Why::NoChecksum | Why::TooBig | Why::OtherApp | Why::OtherSigner | Why::Older | Why::Android | Why::Blocked | Why::Conflict => Next::Page,
            Why::Metered => Next::Anyway,
            Why::NoSpace => Next::Storage,
            Why::Mismatch | Why::Invalid => Next::Again,
            _ => Next::Retry,
        }
    }
}

/// Why it did not go on: the player's sentence, and the raw reason for the log.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Problem {
    pub why: Why,
    pub text: String,
    pub detail: String,
}

impl Problem {
    pub fn new(why: Why, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Problem {
            why,
            text: why.text().to_string(),
            detail,
        }
    }

    /// The same sentence with a number of its own in it.
    pub fn with_text(why: Why, text: impl Into<String>, detail: impl Into<String>) -> Self {
        Problem {
            why,
            text: text.into(),
            detail: detail.into(),
        }
    }

    /// NO_SPACE, with how much is missing.
    pub fn space(need: u64, free: u64) -> Self {
        let missing = need.saturating_sub(free).max(1 << 20);
        Problem::with_text(
            Why::NoSpace,
            format!("The update needs {} free, and {} are. Free up {}, then go on.", mb(need), mb(free), mb(missing)),
            format!("{} needed, {} free", need, free),
        )
    }

    /// BUSY, with the time GitHub allows the next request (`X-RateLimit-Reset` or `Retry-After`, as Unix
    /// seconds; 0 when it did not say).
    pub fn busy(until: i64, now: i64, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        let minutes = if until <= 0 { 0 } else { (until.saturating_sub(now).saturating_add(59) / 60).max(1) };
        if minutes == 0 || minutes > 24 * 60 {
            return Problem::new(Why::Busy, detail);
        }
        let when = if minutes == 1 {
            "a minute".to_string()
        } else if minutes < 60 {
            format!("{} minutes", minutes)
        } else if minutes < 90 {
            "an hour".to_string()
        } else {
            format!("{} hours", (minutes + 30) / 60)
        };
        Problem::with_text(Why::Busy, format!("Try again in {}, or use another network.", when), detail)
    }
}

/// "12.3 MB", "1.5 GB".
pub fn mb(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / 1073741824.0)
    } else {
        format!("{} MB", (bytes as f64 / 1048576.0).round().max(1.0) as u64)
    }
}

impl fmt::Display for Problem {
    /// For the log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.why.title())?;
        if !self.detail.is_empty() {
            write!(f, ": {}", self.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for Problem {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_and_titles() {
        assert_eq!(Why::Mismatch.title(), "The download is damaged");
        assert_eq!(Why::OtherApp.title(), "This is not P3R-Android", "the app's own name, not the old one");
        assert_eq!(Why::NotAllowed.text(), "Android asks once: allow P3R-Android to install apps. The download is kept.");
        assert_eq!(
            Why::OtherSigner.text(),
            "This file does not have the key this app was signed with, so it was not installed. Your app and your saves are as they were."
        );
        assert_eq!(Why::TooBig.text(), "The app downloads up to 1 GB. Get it from the release page.");
        // no text is empty
        for w in [
            Why::Offline,
            Why::CheckOffline,
            Why::Slow,
            Why::Secure,
            Why::Host,
            Why::Busy,
            Why::Server,
            Why::Gone,
            Why::List,
            Why::Metered,
            Why::NoSpace,
            Why::NotWritten,
            Why::Mismatch,
            Why::NoChecksum,
            Why::TooBig,
            Why::Cancelled,
            Why::OtherApp,
            Why::OtherSigner,
            Why::Older,
            Why::Android,
            Why::NotAllowed,
            Why::Aborted,
            Why::Blocked,
            Why::Conflict,
            Why::Invalid,
            Why::Timeout,
            Why::Installer,
        ] {
            assert!(!w.title().is_empty() && !w.text().is_empty());
        }
    }

    #[test]
    fn buttons() {
        assert_eq!(Why::Offline.next(), Next::Retry);
        assert_eq!(Why::CheckOffline.next(), Next::Retry);
        assert_eq!(Why::Slow.next(), Next::Retry);
        assert_eq!(Why::Secure.next(), Next::Retry);
        assert_eq!(Why::Host.next(), Next::Retry);
        assert_eq!(Why::Busy.next(), Next::Retry);
        assert_eq!(Why::Server.next(), Next::Retry);
        assert_eq!(Why::List.next(), Next::Retry);
        assert_eq!(Why::NotWritten.next(), Next::Retry);
        assert_eq!(Why::Cancelled.next(), Next::Retry);
        assert_eq!(Why::NotAllowed.next(), Next::Retry);
        assert_eq!(Why::Aborted.next(), Next::Retry);
        assert_eq!(Why::Timeout.next(), Next::Retry);
        assert_eq!(Why::Installer.next(), Next::Retry);
        assert_eq!(Why::Gone.next(), Next::Page);
        assert_eq!(Why::NoChecksum.next(), Next::Page);
        assert_eq!(Why::TooBig.next(), Next::Page);
        assert_eq!(Why::OtherApp.next(), Next::Page);
        assert_eq!(Why::OtherSigner.next(), Next::Page);
        assert_eq!(Why::Older.next(), Next::Page);
        assert_eq!(Why::Android.next(), Next::Page);
        assert_eq!(Why::Blocked.next(), Next::Page);
        assert_eq!(Why::Conflict.next(), Next::Page);
        assert_eq!(Why::Metered.next(), Next::Anyway);
        assert_eq!(Why::NoSpace.next(), Next::Storage);
        assert_eq!(Why::Mismatch.next(), Next::Again);
        assert_eq!(Why::Invalid.next(), Next::Again);
    }

    #[test]
    fn space_says_how_much_is_missing() {
        let p = Problem::space(42 << 20, 10 << 20);
        assert_eq!(p.why, Why::NoSpace);
        assert_eq!(p.text, "The update needs 42 MB free, and 10 MB are. Free up 32 MB, then go on.");
        assert_eq!(p.detail, "44040192 needed, 10485760 free");
        // never less than a megabyte, and never nothing
        assert!(Problem::space(1 << 20, 1 << 20).text.contains("Free up 1 MB"));
        assert!(Problem::space(5 << 20, 9 << 20).text.contains("Free up 1 MB"));
        assert_eq!(mb(1 << 30), "1.0 GB");
        assert_eq!(mb((3u64 * (1u64 << 30)) / 2), "1.5 GB");
        assert_eq!(mb(12 * (1 << 20) as u64), "12 MB");
        assert_eq!(mb(1), "1 MB");
    }

    #[test]
    fn busy_says_when_to_come_back() {
        let now = 1_000_000;
        assert_eq!(Problem::busy(0, now, "HTTP 403").text, "Try again later, or use another network.");
        // a time that has gone is still a minute away
        assert_eq!(Problem::busy(now - 10, now, "d").text, "Try again in a minute, or use another network.");
        assert_eq!(Problem::busy(now + 30, now, "d").text, "Try again in a minute, or use another network.");
        assert_eq!(Problem::busy(now + 60, now, "d").text, "Try again in a minute, or use another network.");
        assert_eq!(Problem::busy(now + 120, now, "d").text, "Try again in 2 minutes, or use another network.");
        assert_eq!(Problem::busy(now + 59 * 60, now, "d").text, "Try again in 59 minutes, or use another network.");
        assert_eq!(Problem::busy(now + 60 * 60, now, "d").text, "Try again in an hour, or use another network.");
        assert_eq!(Problem::busy(now + 89 * 60, now, "d").text, "Try again in an hour, or use another network.");
        assert_eq!(Problem::busy(now + 90 * 60, now, "d").text, "Try again in 2 hours, or use another network.");
        assert_eq!(Problem::busy(now + 24 * 60 * 60, now, "d").text, "Try again in 24 hours, or use another network.");
        // a day and a half is no time named
        assert_eq!(Problem::busy(now + 36 * 60 * 60, now, "d").text, "Try again later, or use another network.");
        assert_eq!(Problem::busy(0, now, "HTTP 429").detail, "HTTP 429");
    }

    #[test]
    fn display_is_for_the_log() {
        let p = Problem::new(Why::Mismatch, "SHA-256 ab, the release says cd");
        assert_eq!(p.to_string(), "The download is damaged: SHA-256 ab, the release says cd");
        assert_eq!(Problem::new(Why::Gone, "").to_string(), "This version is not there any more");
        assert_eq!(Problem::new(Why::Gone, "HTTP 404").to_string(), "This version is not there any more: HTTP 404");
        let e: &dyn std::error::Error = &p;
        assert_eq!(e.to_string(), p.to_string());
    }
}
