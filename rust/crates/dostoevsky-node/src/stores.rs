//! The stores this library has open, by the address of the box that holds each.
//!
//! Node hands a store back to the addon as an address, and it passes on a value of that kind whoever made it:
//! this addon or another one loaded into the same process. Before the addon reads through such an address it asks
//! here whether the address is that of a box it made and has not yet freed. An address that is not is refused,
//! and nothing is read through it.
//!
//! Node-API has a type tag for the same purpose (`napi_type_tag_object`, version 8 of the interface). This
//! list is used instead: it needs no function newer than the version 6 the rest of the addon keeps to, and it
//! also knows that a box is still there.

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard};

static OPEN: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

fn open() -> MutexGuard<'static, BTreeSet<usize>> {
    // A panic elsewhere while the list was held leaves it whole: an address is in it or is not.
    OPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Puts a box's address on the list. Called before Node is given the address.
pub fn admit(address: usize) {
    open().insert(address);
}

/// Takes an address off the list and says whether it was on it. Called before the box is freed.
pub fn dismiss(address: usize) -> bool {
    open().remove(&address)
}

/// Runs `read` if the address is on the list, and holds the list meanwhile, so that the box cannot be dismissed
/// and freed while `read` looks into it. `None` for an address that is not on the list.
pub fn held<T>(address: usize, read: impl FnOnce() -> T) -> Option<T> {
    let open = open();
    if open.contains(&address) {
        Some(read())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The list is one for the process and the tests run side by side: each uses addresses of its own.

    #[test]
    fn an_address_is_read_through_only_while_it_is_on_the_list() {
        let boxed = Box::new(7u32);
        let address = std::ptr::from_ref(&*boxed).addr();
        assert_eq!(held(address, || *boxed), None);

        admit(address);
        assert_eq!(held(address, || *boxed), Some(7));
        assert_eq!(held(address + 1, || 0), None);
        assert_eq!(held(0, || 0), None);

        assert!(dismiss(address));
        assert_eq!(held(address, || *boxed), None);
        assert!(!dismiss(address));
    }

    #[test]
    fn two_boxes_are_kept_apart() {
        let (one, two) = (Box::new(1u8), Box::new(2u8));
        let (a, b) = (std::ptr::from_ref(&*one).addr(), std::ptr::from_ref(&*two).addr());
        admit(a);
        admit(b);
        assert!(dismiss(a));
        assert_eq!(held(a, || *one), None);
        assert_eq!(held(b, || *two), Some(2));
        assert!(dismiss(b));
    }

    #[test]
    fn the_list_is_held_while_a_box_is_read() {
        let address = std::ptr::from_ref(&*Box::leak(Box::new(0u64))).addr();
        admit(address);
        let seen = held(address, || {
            let other = std::thread::spawn(move || dismiss(address));
            std::thread::sleep(std::time::Duration::from_millis(50));
            // The other thread waits for the list, so the address is still on it here.
            let waiting = !other.is_finished();
            (waiting, other)
        });
        let (waiting, other) = seen.expect("the address was admitted");
        assert!(waiting);
        assert!(other.join().expect("the other thread ended"));
        assert_eq!(held(address, || ()), None);
    }
}
