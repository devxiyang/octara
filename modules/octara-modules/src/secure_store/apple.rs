use std::{ptr, ptr::NonNull};

use objc2_core_foundation::{CFBoolean, CFData, CFMutableDictionary, CFRetained, CFString, CFType};
use objc2_security::{
    SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate, errSecAuthFailed, errSecDuplicateItem, errSecInteractionNotAllowed,
    errSecItemNotFound, errSecMissingEntitlement, errSecNotAvailable, errSecSuccess, errSecUserCanceled, kSecAttrAccessible,
    kSecAttrAccessibleAfterFirstUnlock, kSecAttrAccessibleWhenUnlocked, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, kSecAttrAccount,
    kSecAttrService, kSecClass, kSecClassGenericPassword, kSecReturnData, kSecUseDataProtectionKeychain, kSecValueData,
};
use octara::SensitiveCx;
use octara::diagnostics::codes::KEYCHAIN_ENTITLEMENT_MISSING;
use octara::module::ModuleError;

use crate::secure_store::{AccessPolicy, MacOsKeychain, SecureDelete, SecureGet, SecureSet, StoreCall};

type Query = CFMutableDictionary<CFString, CFType>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keychain {
    DataProtection,
    #[cfg(target_os = "macos")]
    Login,
}

impl Keychain {
    fn accessibility(self, policy: AccessPolicy) -> Option<&'static CFString> {
        // SAFETY: Security exports these constant CFStrings for the lifetime of the process.
        matches!(self, Self::DataProtection).then(|| unsafe {
            match policy {
                AccessPolicy::WhenUnlocked => kSecAttrAccessibleWhenUnlocked,
                AccessPolicy::AfterFirstUnlock => kSecAttrAccessibleAfterFirstUnlock,
                AccessPolicy::WhenUnlockedThisDeviceOnly => kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            }
        })
    }
}

enum Error {
    Status(i32),
    InvalidData(&'static str),
}

impl Error {
    #[allow(non_upper_case_globals)]
    fn into_module_error(self, keychain: Keychain) -> ModuleError {
        match self {
            Self::Status(errSecUserCanceled) => ModuleError::Cancelled,
            Self::Status(errSecNotAvailable) => ModuleError::Unavailable,
            Self::Status(errSecMissingEntitlement) if keychain == Keychain::DataProtection => {
                let code = &KEYCHAIN_ENTITLEMENT_MISSING;
                ModuleError::Failed(format!("[{code}] {} {} (OSStatus {errSecMissingEntitlement})", code.summary, code.cause))
            }
            Self::Status(errSecAuthFailed | errSecInteractionNotAllowed | errSecMissingEntitlement) => ModuleError::PermissionDenied,
            Self::Status(status) => ModuleError::Failed(format!("Keychain operation failed (OSStatus {status})")),
            Self::InvalidData(message) => ModuleError::Failed(message.into()),
        }
    }
}

#[allow(non_upper_case_globals)]
fn run<T>(policy: MacOsKeychain, mut operation: impl FnMut(Keychain) -> Result<T, Error>) -> Result<T, ModuleError> {
    #[cfg(target_os = "macos")]
    let first = match policy {
        MacOsKeychain::DataProtection | MacOsKeychain::DataProtectionOrLogin => Keychain::DataProtection,
        MacOsKeychain::Login => Keychain::Login,
    };
    #[cfg(target_os = "ios")]
    let first = {
        let _ = policy;
        Keychain::DataProtection
    };
    let result = operation(first);
    #[cfg(target_os = "macos")]
    if policy == MacOsKeychain::DataProtectionOrLogin && matches!(result, Err(Error::Status(errSecMissingEntitlement))) {
        return operation(Keychain::Login).map_err(|error| error.into_module_error(Keychain::Login));
    }
    result.map_err(|error| error.into_module_error(first))
}

fn query(service: &str, account: &str, keychain: Keychain) -> CFRetained<Query> {
    let query = Query::with_capacity(6);
    // SAFETY: Security exports these constant CFStrings for the lifetime of the process.
    unsafe {
        query.set(kSecClass, kSecClassGenericPassword);
        query.set(kSecAttrService, &CFString::from_str(service));
        query.set(kSecAttrAccount, &CFString::from_str(account));
        if keychain == Keychain::DataProtection {
            query.set(kSecUseDataProtectionKeychain, CFBoolean::new(true));
        }
    }
    query
}

fn status_result(status: i32) -> Result<(), Error> {
    if status == errSecSuccess { Ok(()) } else { Err(Error::Status(status)) }
}

fn set_attributes(dictionary: &Query, data: &CFData, access: Option<&CFString>) {
    // SAFETY: The keys and their value types match generic password attributes.
    unsafe {
        dictionary.set(kSecValueData, data);
        if let Some(access) = access {
            dictionary.set(kSecAttrAccessible, access);
        }
    }
}

pub(crate) fn set(request: SecureSet, policy: MacOsKeychain) -> Result<(), ModuleError> {
    let (service, account) = request.identity();
    let data = SensitiveCx::with("copy the secret into the Keychain request", |cx| CFData::from_bytes(cx.expose(&request.secret)));
    run(policy, |keychain| set_item(service, account, &data, request.access, keychain))
}

fn set_item(service: &str, account: &str, data: &CFData, access: AccessPolicy, keychain: Keychain) -> Result<(), Error> {
    let lookup_query = query(service, account, keychain);
    let attributes = Query::with_capacity(2);
    let access = keychain.accessibility(access);
    set_attributes(&attributes, data, access);
    // SAFETY: The Security constants identify a valid update for generic password items.
    unsafe {
        let lookup = lookup_query.as_opaque();
        let status = SecItemUpdate(lookup, attributes.as_opaque());
        if status != errSecItemNotFound {
            return status_result(status);
        }
        // A competing writer can add the item between update and add. Retry the update
        // with the original query, which excludes the data and accessibility attributes.
        let insert = query(service, account, keychain);
        set_attributes(&insert, data, access);
        let status = SecItemAdd(insert.as_opaque(), ptr::null_mut());
        if status == errSecDuplicateItem {
            return status_result(SecItemUpdate(lookup, attributes.as_opaque()));
        }
        status_result(status)
    }
}

pub(crate) fn get(request: SecureGet, policy: MacOsKeychain) -> Result<Option<Vec<u8>>, ModuleError> {
    let (service, account) = request.identity();
    run(policy, |keychain| get_item(service, account, keychain))
}

fn get_item(service: &str, account: &str, keychain: Keychain) -> Result<Option<Vec<u8>>, Error> {
    let query = query(service, account, keychain);
    let mut result = ptr::null();
    // SAFETY: The query requests one generic password's data and the out pointer is writable.
    let status = unsafe {
        query.set(kSecReturnData, CFBoolean::new(true));
        SecItemCopyMatching(query.as_opaque(), &mut result)
    };
    if status == errSecItemNotFound {
        return Ok(None);
    }
    status_result(status)?;
    let result = NonNull::new(result.cast_mut()).ok_or(Error::InvalidData("Keychain returned no data"))?;
    // SAFETY: SecItemCopyMatching returns a retained CF object on success.
    let result = unsafe { CFRetained::from_raw(result) };
    let data = result.downcast::<CFData>().map_err(|_| Error::InvalidData("Keychain returned an unexpected data type"))?;
    Ok(Some(data.to_vec()))
}

pub(crate) fn delete(request: SecureDelete, policy: MacOsKeychain) -> Result<bool, ModuleError> {
    let (service, account) = request.identity();
    run(policy, |keychain| delete_item(service, account, keychain))
}

fn delete_item(service: &str, account: &str, keychain: Keychain) -> Result<bool, Error> {
    let query = query(service, account, keychain);
    // SAFETY: The query identifies generic password items by their service and account.
    let status = unsafe { SecItemDelete(query.as_opaque()) };
    if status == errSecItemNotFound {
        return Ok(false);
    }
    status_result(status).map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_protection_sets_keychain_and_accessibility_attributes() {
        let keychain = Keychain::DataProtection;
        let query = query("example.service", "example.account", keychain);
        // SAFETY: Security exports these constant CFStrings for the lifetime of the process.
        unsafe {
            assert_eq!(&*query.get(kSecUseDataProtectionKeychain).unwrap().downcast::<CFBoolean>().unwrap(), CFBoolean::new(true));
            for (policy, expected) in [
                (AccessPolicy::WhenUnlocked, kSecAttrAccessibleWhenUnlocked),
                (AccessPolicy::AfterFirstUnlock, kSecAttrAccessibleAfterFirstUnlock),
                (AccessPolicy::WhenUnlockedThisDeviceOnly, kSecAttrAccessibleWhenUnlockedThisDeviceOnly),
            ] {
                let attributes = Query::with_capacity(2);
                set_attributes(&attributes, &CFData::from_bytes(b"example"), keychain.accessibility(policy));
                assert_eq!(&*attributes.get(kSecAttrAccessible).unwrap().downcast::<CFString>().unwrap(), expected);
            }
        }
    }

    #[test]
    fn data_protection_missing_entitlement_is_actionable() {
        let error = run(MacOsKeychain::default(), |keychain| {
            assert_eq!(keychain, Keychain::DataProtection);
            status_result(errSecMissingEntitlement)
        })
        .unwrap_err();
        let ModuleError::Failed(message) = error else { panic!("expected missing-entitlement diagnostic") };
        assert!(message.contains(KEYCHAIN_ENTITLEMENT_MISSING.id));
        assert!(message.contains("-34018"));
        assert!(message.contains("keychain-access-groups"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn login_omits_data_protection_attributes() {
        run(MacOsKeychain::Login, |keychain| {
            assert_eq!(keychain, Keychain::Login);
            let query = query("example.service", "example.account", keychain);
            set_attributes(&query, &CFData::from_bytes(b"example"), keychain.accessibility(AccessPolicy::WhenUnlockedThisDeviceOnly));
            // SAFETY: Security exports these constant CFStrings for the lifetime of the process.
            unsafe {
                assert!(!query.contains_key(kSecUseDataProtectionKeychain));
                assert!(!query.contains_key(kSecAttrAccessible));
                assert!(query.contains_key(kSecValueData));
            }
            Ok(())
        })
        .unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fallback_retries_only_missing_entitlement_and_maps_retry_result() {
        let mut attempts = Vec::new();
        let result = run(MacOsKeychain::DataProtectionOrLogin, |keychain| {
            attempts.push(keychain);
            status_result(if keychain == Keychain::DataProtection { errSecMissingEntitlement } else { errSecAuthFailed })
        });
        assert_eq!(attempts, [Keychain::DataProtection, Keychain::Login]);
        assert_eq!(result, Err(ModuleError::PermissionDenied));

        for (status, expected) in [
            (errSecSuccess, Ok(())),
            (errSecUserCanceled, Err(ModuleError::Cancelled)),
            (errSecAuthFailed, Err(ModuleError::PermissionDenied)),
            (errSecInteractionNotAllowed, Err(ModuleError::PermissionDenied)),
            (errSecNotAvailable, Err(ModuleError::Unavailable)),
        ] {
            let mut attempts = Vec::new();
            let result = run(MacOsKeychain::DataProtectionOrLogin, |keychain| {
                attempts.push(keychain);
                status_result(status)
            });
            assert_eq!(attempts, [Keychain::DataProtection]);
            assert_eq!(result, expected);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn missing_item_does_not_trigger_login_search() {
        let result = run(MacOsKeychain::DataProtectionOrLogin, |keychain| {
            assert_eq!(keychain, Keychain::DataProtection);
            Ok(None::<Vec<u8>>)
        });
        assert_eq!(result, Ok(None));
    }

    #[cfg(target_os = "ios")]
    #[test]
    fn ios_ignores_macos_policy_including_fallback() {
        for policy in [MacOsKeychain::Login, MacOsKeychain::DataProtectionOrLogin] {
            let mut attempts = Vec::new();
            let error = run(policy, |keychain| {
                attempts.push(keychain);
                status_result(errSecMissingEntitlement)
            })
            .unwrap_err();
            assert_eq!(attempts, [Keychain::DataProtection]);
            assert!(error.to_string().contains(KEYCHAIN_ENTITLEMENT_MISSING.id));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires an unlocked macOS login keychain"]
    fn login_keychain_round_trip() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let service = "org.octara.secure-store.test";
        let account = format!("{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
        let policy = MacOsKeychain::Login;
        let write = |value: &[u8]| {
            set(
                SecureSet {
                    service: service.into(),
                    account: account.clone().into(),
                    secret: value.to_vec().into(),
                    access: AccessPolicy::default(),
                },
                policy,
            )
        };
        let read = || get(SecureGet { service: service.into(), account: account.clone().into() }, policy);
        let remove = || delete(SecureDelete { service: service.into(), account: account.clone().into() }, policy);

        write(b"initial example").unwrap();
        let initial = read();
        let updated = write(b"updated example");
        let final_value = read();
        let removed = remove();
        assert_eq!(initial, Ok(Some(b"initial example".to_vec())));
        assert_eq!(updated, Ok(()));
        assert_eq!(final_value, Ok(Some(b"updated example".to_vec())));
        assert_eq!(removed, Ok(true));
        assert_eq!(read(), Ok(None));
        assert_eq!(remove(), Ok(false));
    }
}
