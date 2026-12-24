//! Descriptor sets that do not fit a push: pools per submission slot, reset when the slot comes round.

use crate::gfx::vk::*;
use crate::vred_once;

/// Submission slots.
pub const NSLOT: usize = 8;
/// Pools of a slot.
pub const MAXPOOLS: usize = 64;
/// Sets of a pool.
pub const MAX_SETS: u32 = 1024;
/// A pool's descriptors by type.
pub const POOL_SIZES: [(VkDescriptorType, u32); 8] = [
    (VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, 8192),
    (VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2048),
    (VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 8192),
    (VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, 1024),
    (VK_DESCRIPTOR_TYPE_SAMPLER, 1024),
    (VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 1024),
    (VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, 256),
    (VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER, 256),
];

/// The driver's part.
pub trait Api {
    fn create_pool(&mut self) -> Option<VkDescriptorPool>;
    fn allocate(&mut self, pool: VkDescriptorPool, layout: VkDescriptorSetLayout) -> Result<VkDescriptorSet, VkResult>;
    fn reset_pool(&mut self, pool: VkDescriptorPool);
}

/// Valid as zero bytes.
pub struct Sets {
    slot: usize,
    pools: [[VkDescriptorPool; MAXPOOLS]; NSLOT],
    /// Pools made, and the one being filled, per slot.
    n: [usize; NSLOT],
    cur: [usize; NSLOT],
}

impl Sets {
    /// The slot's last submission is done: its sets are free again.
    pub fn begin(&mut self, api: &mut impl Api, slot: u32) {
        self.slot = slot as usize % NSLOT;
        let s = self.slot;
        for i in 0..self.n[s] {
            api.reset_pool(self.pools[s][i]);
        }
        self.cur[s] = 0;
    }

    /// A set of `layout`; null when none can be had.
    pub fn alloc(&mut self, api: &mut impl Api, layout: VkDescriptorSetLayout) -> VkDescriptorSet {
        let s = self.slot;
        loop {
            let i = self.cur[s];
            if i == self.n[s] {
                if i == MAXPOOLS {
                    vred_once!("descriptor pools exhausted in one submission");
                    return VkDescriptorSet::NULL;
                }
                let Some(p) = api.create_pool() else {
                    vred_once!("descriptor pool not made");
                    return VkDescriptorSet::NULL;
                };
                self.pools[s][i] = p;
                self.n[s] += 1;
            }
            match api.allocate(self.pools[s][i], layout) {
                Ok(set) => return set,
                Err(VK_ERROR_OUT_OF_POOL_MEMORY | VK_ERROR_FRAGMENTED_POOL) => self.cur[s] += 1,
                Err(r) => {
                    vred_once!("vkAllocateDescriptorSets {r}");
                    return VkDescriptorSet::NULL;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pools of `room` sets each, numbered from 1.
    struct Fake {
        room: u32,
        used: Vec<u32>,
        fail_create: bool,
        error: Option<VkResult>,
        log: Vec<(&'static str, u64)>,
    }

    impl Fake {
        fn new(room: u32) -> Fake {
            Fake { room, used: Vec::new(), fail_create: false, error: None, log: Vec::new() }
        }
    }

    impl Api for Fake {
        fn create_pool(&mut self) -> Option<VkDescriptorPool> {
            if self.fail_create {
                return None;
            }
            self.used.push(0);
            self.log.push(("create", self.used.len() as u64));
            Some(VkDescriptorPool(self.used.len() as u64))
        }
        fn allocate(&mut self, p: VkDescriptorPool, _l: VkDescriptorSetLayout) -> Result<VkDescriptorSet, VkResult> {
            if let Some(e) = self.error {
                return Err(e);
            }
            let u = &mut self.used[p.0 as usize - 1];
            if *u == self.room {
                return Err(if p.0 % 2 == 1 { VK_ERROR_OUT_OF_POOL_MEMORY } else { VK_ERROR_FRAGMENTED_POOL });
            }
            *u += 1;
            self.log.push(("set", p.0));
            Ok(VkDescriptorSet(p.0 * 100 + u64::from(*u)))
        }
        fn reset_pool(&mut self, p: VkDescriptorPool) {
            self.used[p.0 as usize - 1] = 0;
            self.log.push(("reset", p.0));
        }
    }

    fn sets() -> Box<crate::gfx::draw::Draw> {
        crate::gfx::draw::Draw::boxed()
    }

    #[test]
    fn pools_fill_in_order_and_a_slot_that_comes_round_is_reset() {
        let mut d = sets();
        let (s, mut f) = (&mut d.sets, Fake::new(2));
        let l = VkDescriptorSetLayout(1);
        s.begin(&mut f, 0);
        let got: Vec<u64> = (0..3).map(|_| s.alloc(&mut f, l).0).collect();
        assert_eq!(got, [101, 102, 201]);
        s.begin(&mut f, 1);
        assert_eq!(s.alloc(&mut f, l).0, 301);
        f.log.clear();
        s.begin(&mut f, 8); // slot 0 again
        assert_eq!(f.log, [("reset", 1), ("reset", 2)]);
        let got: Vec<u64> = (0..5).map(|_| s.alloc(&mut f, l).0).collect();
        assert_eq!(got, [101, 102, 201, 202, 401]);
    }

    #[test]
    fn another_error_ends_the_search_and_a_slot_has_64_pools() {
        let mut d = sets();
        let (s, mut f) = (&mut d.sets, Fake::new(1));
        let l = VkDescriptorSetLayout(1);
        s.begin(&mut f, 0);
        f.error = Some(VK_ERROR_DEVICE_LOST);
        assert!(s.alloc(&mut f, l).is_null());
        assert_eq!(f.used.len(), 1);
        f.error = None;
        for _ in 0..64 {
            assert!(!s.alloc(&mut f, l).is_null());
        }
        assert!(s.alloc(&mut f, l).is_null());
        assert_eq!(f.used.len(), 64);
        let mut d = sets();
        let mut f = Fake::new(1);
        f.fail_create = true;
        d.sets.begin(&mut f, 0);
        assert!(d.sets.alloc(&mut f, l).is_null());
        f.fail_create = false;
        assert_eq!(d.sets.alloc(&mut f, l).0, 101); // the failed pool is not counted
    }

    #[test]
    fn a_pool_has_the_c_s_sizes() {
        let n: Vec<u32> = POOL_SIZES.iter().map(|p| p.1).collect();
        assert_eq!(n, [8192, 2048, 8192, 1024, 1024, 1024, 256, 256]);
        let t: Vec<i32> = POOL_SIZES.iter().map(|p| p.0).collect();
        assert_eq!(t, [6, 7, 1, 2, 0, 3, 4, 5]);
    }
}
