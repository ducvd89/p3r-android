//! `nn::friends`: no friends service. Lists are empty and requests fail.

use crate::hle::{NnResult, RES_FAIL, RES_OK};
use crate::hle_force;

answer! { c"connects to the friends service";
    c"_ZN2nn7friends10InitializeEv" initialize
    c"_ZN2nn7friends12SetAllocatorEPFPvmEPFvS1_mE" set_allocator
}

// The count comes first: 0 entries, with the result each overload's callers were seen to take.
macro_rules! empty_lists {
    ($($sym:literal $name:ident = $result:expr;)+) => {$(
        hle_force!($sym, c"an empty list", fn $name(count: *mut i32) -> NnResult {
            // SAFETY: NULL or the game's count.
            unsafe { if !count.is_null() { count.write(0) } };
            $result
        });
    )+};
}
empty_lists! {
    c"_ZN2nn7friends13GetFriendListEPiPNS0_6FriendERKNS_7account3UidEiiRKNS0_12FriendFilterE" friend_list = RES_FAIL;
    c"_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEiiRKNS0_12FriendFilterE" friend_ids = RES_OK;
    c"_ZN2nn7friends18GetBlockedUserListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEii" blocked_list = RES_FAIL;
}

answer! { c"friends service: fails"; NnResult = RES_FAIL;
    c"_ZN2nn7friends14GetProfileListEPNS0_12AsyncContextEPNS0_7ProfileERKNS_7account3UidEPKNS5_23NetworkServiceAccountIdEi" profiles
    c"_ZN2nn7friends16UpdateFriendInfoEPNS0_6FriendERKNS_7account3UidEPKNS3_23NetworkServiceAccountIdEi" update_info
    c"_ZN2nn7friends25EnsureFriendListAvailableEPNS0_12AsyncContextERKNS_7account3UidE" ensure_list
    c"_ZN2nn7friends14AddPlayHistoryERKNS_7account3UidERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameESA_" add_play_history
    c"_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyERKNS_7account3UidEb" play_history_key
    c"_ZN2nn7friends17NotificationQueue10InitializeERKNS_7account3UidE" queue_initialize
    c"_ZN2nn7friends18ShowUserDetailInfoERKNS_7account3UidERKNS1_23NetworkServiceAccountIdERKNS0_15InAppScreenNameESA_" user_detail
    c"_ZN2nn7friends28DeclareOpenOnlinePlaySessionERKNS_7account3UidE" open_session
    c"_ZN2nn7friends29DeclareCloseOnlinePlaySessionERKNS_7account3UidE" close_session
    c"_ZN2nn7friends12UserPresence10InitializeERKNS_7account3UidE" presence_initialize
    c"_ZN2nn7friends12UserPresence14SetDescriptionEPKc" presence_description
    c"_ZN2nn7friends12UserPresence6CommitEv" presence_commit
}
