use core_foundation::{
    base::{CFType, TCFType},
    data::CFData,
    dictionary::CFDictionary,
    string::{CFString, CFStringRef},
};
use security_framework_sys::{
    access_control::kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
    base::{errSecDuplicateItem, errSecItemNotFound},
    item::{kSecAttrAccount, kSecAttrService, kSecClass, kSecClassGenericPassword, kSecValueData},
};
use zeroize::Zeroizing;

// security-framework-sys exports the accessibility values but omits their key.
extern "C" {
    static kSecAttrAccessible: CFStringRef;
}

#[cfg(target_os = "ios")]
pub(super) fn read(service: &str, account: &str) -> Option<Zeroizing<String>> {
    use security_framework::item::{ItemClass, ItemSearchOptions, SearchResult};
    use security_framework_sys::keychain_item::SecItemUpdate;

    let mut items = ItemSearchOptions::new()
        .class(ItemClass::generic_password())
        .service(service)
        .account(account)
        .load_attributes(true)
        .load_data(true)
        .search()
        .ok()?;
    let SearchResult::Dict(item) = items.pop()? else {
        return None;
    };
    read_item(&item, |old, changes| unsafe {
        let string = CFString::wrap_under_get_rule;
        let query = CFDictionary::from_CFType_pairs(&[
            (string(kSecClass), string(kSecClassGenericPassword)),
            (string(kSecAttrService), CFString::from(service)),
            (string(kSecAttrAccount), CFString::from(account)),
            (string(kSecAttrAccessible), old),
        ]);
        SecItemUpdate(query.as_concrete_TypeRef(), changes.as_concrete_TypeRef())
    })
}

/// Updates the item in place and adds it only when it is missing, so a failed write keeps the old secret.
#[cfg(target_os = "ios")]
pub(super) fn write(service: &str, account: &str, secret: &[u8]) -> bool {
    use security_framework_sys::keychain_item::{SecItemAdd, SecItemUpdate};
    let (query, data, class) = write_attributes(service, account, secret);
    let query_dict = CFDictionary::from_CFType_pairs(&query);
    let changes_dict = CFDictionary::from_CFType_pairs(&data);
    let all = CFDictionary::from_CFType_pairs(&[query, data, class].concat());
    write_item(
        || unsafe { SecItemUpdate(query_dict.as_concrete_TypeRef(), changes_dict.as_concrete_TypeRef()) },
        || unsafe { SecItemAdd(all.as_concrete_TypeRef(), std::ptr::null_mut()) },
    )
}

type Attributes = Vec<(CFString, CFType)>;

/// The query matches the item in any accessibility class. An update changes only the data:
/// an item from an older build may carry an access-control object, and `read` moves a legacy class.
/// A new item gets ThisDeviceOnly.
fn write_attributes(service: &str, account: &str, secret: &[u8]) -> (Attributes, Attributes, Attributes) {
    let key = |k: CFStringRef| unsafe { CFString::wrap_under_get_rule(k) };
    let query = unsafe {
        vec![
            (key(kSecClass), key(kSecClassGenericPassword).into_CFType()),
            (key(kSecAttrService), CFString::from(service).into_CFType()),
            (key(kSecAttrAccount), CFString::from(account).into_CFType()),
        ]
    };
    let data = vec![(key(unsafe { kSecValueData }), CFData::from_buffer(secret).into_CFType())];
    let class = unsafe {
        vec![(key(kSecAttrAccessible), key(kSecAttrAccessibleWhenUnlockedThisDeviceOnly).into_CFType())]
    };
    (query, data, class)
}

fn write_item(mut update: impl FnMut() -> i32, add: impl FnOnce() -> i32) -> bool {
    match update() {
        0 => true,
        // Another writer added the item between the two calls.
        status if status == errSecItemNotFound => match add() {
            0 => true,
            status if status == errSecDuplicateItem => update() == 0,
            _ => false,
        },
        _ => false,
    }
}

fn read_item(
    item: &CFDictionary,
    update: impl FnOnce(CFString, CFDictionary<CFString, CFString>) -> i32,
) -> Option<Zeroizing<String>> {
    let value = |key: CFStringRef| {
        item.find(key.cast())
            .map(|v| unsafe { CFType::wrap_under_get_rule(*v) })
    };
    let data = value(unsafe { kSecValueData })?.downcast_into::<CFData>()?;
    let password = Zeroizing::new(std::str::from_utf8(data.bytes()).ok()?.to_owned());
    let accessible = unsafe { CFString::wrap_under_get_rule(kSecAttrAccessible) };
    let current =
        unsafe { CFString::wrap_under_get_rule(kSecAttrAccessibleWhenUnlockedThisDeviceOnly) };
    if let Some(old) =
        value(accessible.as_concrete_TypeRef()).and_then(|v| v.downcast_into::<CFString>())
    {
        if old != current {
            // A failed update leaves the item available for the next read.
            let _ = update(
                old,
                CFDictionary::from_CFType_pairs(&[(accessible, current)]),
            );
        }
    }
    Some(password)
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_framework_sys::access_control::kSecAttrAccessibleWhenUnlocked;

    #[test]
    fn keychain_write_updates_in_place_and_adds_only_a_missing_item() {
        let run = |statuses: &[i32], added: i32| {
            let (calls, adds) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
            let ok = write_item(
                || { calls.set(calls.get() + 1); statuses[calls.get() - 1] },
                || { adds.set(adds.get() + 1); added },
            );
            (ok, calls.get(), adds.get())
        };
        assert_eq!(run(&[0], 0), (true, 1, 0));
        // A locked device or any other failure leaves the old item and adds nothing.
        assert_eq!(run(&[-25308], 0), (false, 1, 0));
        assert_eq!(run(&[errSecItemNotFound], 0), (true, 1, 1));
        assert_eq!(run(&[errSecItemNotFound], -1), (false, 1, 1));
        assert_eq!(run(&[errSecItemNotFound, 0], errSecDuplicateItem), (true, 2, 1));

        let (query, data, class) = write_attributes("lagom.key", "id", b"refresh");
        let key = |k: CFStringRef| unsafe { CFString::wrap_under_get_rule(k) };
        let has = |list: &Attributes, k: CFStringRef| list.iter().any(|(name, _)| *name == key(k));
        assert!(!has(&query, unsafe { kSecAttrAccessible }) && !has(&query, unsafe { kSecValueData }));
        assert_eq!(data.len(), 1);
        assert_eq!(data[0].1.clone().downcast_into::<CFData>().unwrap().bytes(), b"refresh");
        assert_eq!(class.len(), 1);
        assert!(has(&class, unsafe { kSecAttrAccessible }));
        let this_device = key(unsafe { kSecAttrAccessibleWhenUnlockedThisDeviceOnly });
        assert_eq!(class[0].1.clone().downcast_into::<CFString>().unwrap(), this_device);
    }

    #[test]
    fn keychain_read_keeps_secret_and_updates_only_legacy_accessibility() {
        let key = unsafe { CFString::wrap_under_get_rule(kSecAttrAccessible) };
        let current =
            unsafe { CFString::wrap_under_get_rule(kSecAttrAccessibleWhenUnlockedThisDeviceOnly) };
        let legacy = unsafe { CFString::wrap_under_get_rule(kSecAttrAccessibleWhenUnlocked) };
        for class in [&legacy, &current] {
            let item = CFDictionary::from_CFType_pairs(&[
                (key.clone(), class.as_CFType()),
                (
                    unsafe { CFString::wrap_under_get_rule(kSecValueData) },
                    CFData::from_buffer(b"fixture").into_CFType(),
                ),
            ]);
            let mut attempted = false;
            let password = read_item(&item.to_untyped(), |old, changes| {
                attempted = true;
                assert_eq!(old, legacy);
                assert_eq!(changes.len(), 1);
                assert_eq!(*changes.get(&key), current);
                -1
            });
            assert_eq!(attempted, class == &legacy);
            assert_eq!(&**password.unwrap(), "fixture");
        }
    }
}
