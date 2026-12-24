//! The shop (`nn::ec`), add-on contents (`nn::aoc`) and the web applet.

use super::addons;
use crate::hle::{NnResult, RES_FAIL, RES_OK};
use crate::{env, hle_force, hle_force_big};
use std::ffi::{c_char, c_void};
use std::sync::OnceLock;

unsafe extern "C" {
    // hle_thread.c
    fn hle_bind_system_event(g: *mut c_void, autoclear: i32);
    // hle_fs.c: the index's DM_AOC_DIR entry opens (a [RED] line when not)
    fn dm_aoc_usable(index: i32) -> i32;
    // app_state/guest.rs
    fn dm_applet_enter(name: *const c_char);
    fn dm_applet_leave();
}

/// The add-on indexes owned, in order. One that cannot be read is not owned: the game would mount it and
/// stop there.
fn owned() -> &'static [i32] {
    static OWNED: OnceLock<Vec<i32>> = OnceLock::new();
    OWNED.get_or_init(|| {
        let dir = env::non_empty("DM_AOC_DIR");
        let mut list: Vec<i32> = dir
            .iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flatten()
            .filter_map(|e| addons::index(e.ok()?.file_name().to_str()?))
            .take(2000)
            .collect();
        list.sort_unstable();
        list.dedup(); // a folder and its replacement image are one add-on
        // SAFETY: a plain index.
        list.retain(|&i| unsafe { dm_aoc_usable(i) } != 0);
        let names: Vec<String> = list.iter().map(i32::to_string).collect();
        log!("aoc: reporting {} add-on contents {{{}}} ({})", list.len(), names.join(","), dir.as_deref().unwrap_or("no DM_AOC_DIR"));
        list
    })
}

// On the big stack: the first query lists the folder and logs.
hle_force_big!(c"_ZN2nn3aoc17CountAddOnContentEv", c"the launcher's add-ons", fn count() -> i32 {
    owned().len() as i32
});
hle_force_big!(c"_ZN2nn3aoc16ListAddOnContentEPiii", c"the launcher's add-ons", fn list(out: *mut i32, offset: i32, max: i32) -> i32 {
    let found = owned().iter().skip(offset.max(0) as usize).take(max.max(0) as usize);
    let mut n = 0;
    for &i in found {
        // SAFETY: the game's array of `max`.
        unsafe { out.add(n).write(i) };
        n += 1;
    }
    n as i32
});
// The game polls it with TryWait and aborts if it is not initialized.
hle_force!(c"_ZN2nn3aoc31GetAddOnContentListChangedEventEPNS_2os11SystemEventE", c"bound, never signalled", fn changed_event(ev: *mut c_void) {
    // SAFETY: the game's SystemEvent.
    unsafe { hle_bind_system_event(ev, 0) };
});

// The shop applets: as if the player closed the shop at once.
macro_rules! shop {
    ($($sym:literal $name:ident = $what:literal;)+) => {$(
        hle_force_big!($sym, c"shop applet: there is no shop", fn $name() {
            // SAFETY: entered and left in pairs.
            unsafe { dm_applet_enter(c"shop".as_ptr()) };
            log!("ec::{} (cut): the host has no shop", $what);
            // SAFETY: as above.
            unsafe { dm_applet_leave() };
        });
    )+};
}
shop! {
    c"_ZN2nn2ec24ShowShopAddOnContentListENS_13ApplicationIdERKNS_7account10UserHandleE" add_on_list = "ShowShopAddOnContentList";
    c"_ZN2nn2ec30ShowShopApplicationInformationENS_13ApplicationIdE" information = "ShowShopApplicationInformation";
    c"_ZN2nn2ec30ShowShopApplicationInformationENS_13ApplicationIdERKNS_7account10UserHandleE" information_for = "ShowShopApplicationInformation";
    c"_ZN2nn2ec24ShowShopSubscriptionListENS_13ApplicationIdERKNS_7account10UserHandleE" subscriptions = "ShowShopSubscriptionList";
    c"_ZN2nn2ec26ShowShopConsumableItemListENS_13ApplicationIdERKNS_7account10UserHandleE" consumables = "ShowShopConsumableItemList";
    c"_ZN2nn2ec28ShowShopConsumableItemDetailENS_13ApplicationIdERKNS0_12ConsumableIdENS0_5NsUidERKNS_7account10UserHandleE" consumable = "ShowShopConsumableItemDetail";
    c"_ZN2nn2ec27ShowShopSubscriptionDetailsERKNS0_8CourseIdENS0_5NsUidERKNS_7account10UserHandleE" subscription = "ShowShopSubscriptionDetails";
}

// The shop service accessor Unreal's online subsystem sets up at start: the library starts, an accessor
// never does, so no request is sent. Stubbed whole: the SDK's destructor aborts unless Finalize succeeds.
answer! { c"shop accessors: nothing to set up"; NnResult = RES_OK;
    c"_ZN2nn2ec33InitializeForShopServiceAccessorsEPvm" accessors_initialize
}
answer! { c"shop accessor: no session";
    c"_ZN2nn2ec31FinalizeForShopServiceAccessorsEv" accessors_finalize
    c"_ZN2nn2ec19ShopServiceAccessorC1Ev" accessor_new
    c"_ZN2nn2ec19ShopServiceAccessorD1Ev" accessor_drop
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponseC1Ev" response_new
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponseD1Ev" response_drop
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponse6CancelEv" response_cancel
}
answer! { c"shop: unavailable"; NnResult = RES_FAIL;
    c"_ZN2nn2ec19ShopServiceAccessor10InitializeERKNS0_11ShopServiceE" accessor_initialize
    c"_ZN2nn2ec19ShopServiceAccessor7RequestEPNS1_13AsyncResponseERKNS_7account3UidENS0_11ShopService6MethodEPKcRKNS1_8PostDataENS_8TimeSpanE" request
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponse3GetEPvm" response_get
}
answer! { c"complete at once"; u32 = 1;
    c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponse7TryWaitEv" response_done
}
answer! { c"no error code"; u64 = 0;
    c"_ZNK2nn2ec19ShopServiceAccessor13AsyncResponse12GetErrorCodeEv" response_error
}
hle_force!(c"_ZN2nn2ec19ShopServiceAccessor13AsyncResponse7GetSizeEPm", c"no data", fn response_size(_this: *mut c_void, size: *mut usize) -> NnResult {
    // SAFETY: NULL or the game's size.
    unsafe { if !size.is_null() { size.write(0) } };
    RES_FAIL
});

// The web applet.
hle_force_big!(c"_ZN2nn3web11ShowWebPageEPNS0_18WebPageReturnValueERKNS0_14ShowWebPageArgE", c"no web applet", fn web_page() -> NnResult {
    log!("web::ShowWebPage (cut)");
    RES_FAIL
});
hle_force_big!(c"_ZN2nn3web19ShowOfflineHtmlPageEPNS0_26OfflineHtmlPageReturnValueERKNS0_22ShowOfflineHtmlPageArgE", c"offline page: accepted", fn offline_page(out: *mut u32) -> NnResult {
    log!("web::ShowOfflineHtmlPage (auto-accepted)");
    // SAFETY: NULL or the game's return value, whose first word is the exit reason.
    unsafe { if !out.is_null() { out.write(4) } }; // CallbackUrlReached
    RES_OK
});
