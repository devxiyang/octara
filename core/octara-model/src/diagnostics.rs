//! Shared diagnostic codes for failures and warnings detected at runtime.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// A registered diagnostic and the rule behind it.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Code {
    pub id: &'static str,
    pub severity: Severity,
    pub summary: &'static str,
    pub cause: &'static str,
    pub doc: &'static str,
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id)
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    #[serde(with = "code_id")]
    pub code: &'static Code,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

impl Diagnostic {
    pub fn new(code: &'static Code, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), location: None }
    }

    pub fn severity(&self) -> Severity {
        self.code.severity
    }
}

mod code_id {
    use super::{Code, codes};
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub(super) fn serialize<S: Serializer>(code: &&Code, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(code.id)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<&'static Code, D::Error> {
        let id = String::deserialize(deserializer)?;
        codes::lookup(&id).ok_or_else(|| D::Error::custom(format!("unknown diagnostic code `{id}`")))
    }
}

/// The registry used by the runtime and its inspection tools.
pub mod codes {
    use super::{Code, Severity};

    macro_rules! register {
        ($($name:ident: $severity:ident, $summary:literal, $cause:literal, $doc:literal;)*) => {
            $(
                #[doc = $summary]
                pub static $name: Code = Code {
                    id: stringify!($name),
                    severity: Severity::$severity,
                    summary: $summary,
                    cause: $cause,
                    doc: $doc,
                };
            )*
            pub static ALL: &[&Code] = &[$(&$name),*];
        };
    }

    pub fn lookup(id: &str) -> Option<&'static Code> {
        ALL.iter().copied().find(|code| code.id == id)
    }

    register! {
        CYCLE: Error,
            "A reactive computation depends on its own output.",
            "A dynamic read reaches a computation already on the evaluation stack.",
            "docs/ARCHITECTURE.md#the-cycle";
        FLUSH_RUNAWAY: Error,
            "Reactive updates exhausted the cycle budget.",
            "Post-commit effects keep writing values that cause more effects to run.",
            "docs/ARCHITECTURE.md#the-cycle";
        LAYOUT_LOOP: Warning,
            "A window did not settle within the projection round budget.",
            "Geometry feedback changed state that kept invalidating the inputs to layout.",
            "docs/ARCHITECTURE.md#the-cycle";
        READ_DISPOSED: Error,
            "A reactive handle was read after its owning scope was disposed.",
            "A copy of the handle survived the runtime allocation it names.",
            "docs/ARCHITECTURE.md#the-cycle";
        WRITE_DISPOSED: Error,
            "A reactive handle was written after its owning scope was disposed.",
            "A queued task or handler retained a handle to state whose scope retired.",
            "docs/ARCHITECTURE.md#the-cycle";
        WRONG_RUNTIME: Error,
            "A reactive handle was used with a different application.",
            "A handle names a slot and generation in one runtime namespace.",
            "docs/ARCHITECTURE.md#the-cycle";
        DUPLICATE_PERSISTED_KEY: Error,
            "A scope declared the same persisted key more than once.",
            "A persisted key must uniquely identify one value within its structural owner.",
            "docs/ARCHITECTURE.md#the-cycle";
        PERSISTED_TYPE_CHANGED: Warning,
            "A persisted key was requested with a different type.",
            "The stored value's type differs from the type declared for this key.",
            "docs/ARCHITECTURE.md#the-cycle";
        DUPLICATE_ROW_KEY: Error,
            "Two rows in one structural region have the same key.",
            "A keyed region uses each key to identify exactly one row.",
            "docs/ARCHITECTURE.md#the-cycle";
        LIST_ITEM_UNAVAILABLE: Error,
            "A retained row read a key absent from its current source.",
            "Row inputs read from the current collection, so a removed key cannot supply its previous value.",
            "docs/ARCHITECTURE.md#the-cycle";
        JOIN_FANOUT: Warning,
            "A join change invalidated many rows on the opposite side.",
            "Many rows share the same join key and must each update when its match changes.",
            "docs/ARCHITECTURE.md#the-cycle";
        STALE_TARGET: Error,
            "An input target no longer names its original receiver.",
            "The window, tree incarnation, node, or editor session changed since the target was chosen.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INSPECT_PROTOCOL: Error,
            "An inspection request uses an unsupported protocol version.",
            "The request must name the protocol version accepted by the inspection host.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INSPECT_REQUEST: Error,
            "An inspection request could not be decoded.",
            "The request is malformed or it exceeds the transport's input limit.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INSPECT_RESPONSE: Error,
            "An inspection response could not be encoded.",
            "The receipt payload is invalid or it exceeds the transport's output limit.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INSPECT_RESTART_UNAVAILABLE: Error,
            "The inspection host refused a development restart command.",
            "Only a dev host provides restart state export and shutdown commands.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INSPECT_DEVTOOLS_UNAVAILABLE: Error,
            "The inspection host does not enable DevTools.",
            "Live editing and development observations require a debug inspection session.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INSPECT_PATCH_INVALID: Error,
            "An inspection patch contains an invalid override.",
            "The patch names an unknown token or supplies values outside the supported range.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INSPECT_SHADER_PATCH: Error,
            "An author shader patch could not be applied.",
            "The renderer could not compile or install the shader for the selected drawing.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INSPECT_REPRO_UNAVAILABLE: Error,
            "The inspection host is unable to record a reproduction.",
            "Recording requires a debug inspection host with an application entry point.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INSPECT_REPRO_FAILED: Error,
            "The reproduction could not be captured or verified.",
            "The recording may be incomplete, contain redacted input, or differ from the replayed application.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        CLIPPED_TEXT: Warning,
            "A text element is clipped at its settled layout size.",
            "The host truncated the text with an ellipsis or a line limit.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        MISSING_SEMANTICS: Error,
            "An interactive element has no accessible name.",
            "The element has no nonblank label, text alternative, or usable labeling relationship.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        DEAD_FOCUS_TARGET: Warning,
            "A focus target cannot be reached in the settled window.",
            "The target is hidden, inert, has empty bounds, or is outside the active modal.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        BUILD_MISMATCH: Error,
            "The inspected process differs from the launch receipt.",
            "The process identifier or executable digest in the Inspector response differs from the expected build.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        INPUT_REJECTED: Warning,
            "The action cannot be delivered to the requested target.",
            "The current hit, focus, modal scope, or input payload does not accept the action.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        CAPTURE_UNAVAILABLE: Warning,
            "The host cannot capture the requested frame.",
            "The requested capture has no available presentation or painting source.",
            "docs/ARCHITECTURE.md#inspection-simulation-and-releases";
        UNSUPPORTED_GPU_HARDWARE: Error,
            "The GPU or operating system does not meet Octara's rendering requirements.",
            "Apple requires Apple7 or later and macOS 15.4 or iOS 18.4 or later. The Vulkan 1.3 Modern Profile requires 16,384 bindless sampled-image slots, buffer device addresses, subgroup size 16 or greater with basic, ballot, arithmetic and shuffle operations, 256 compute workgroup invocations, native FP16, dynamic rendering, synchronization2, scalar block layout, indirect draw counts and timeline semaphores.",
            "docs/GPU_DRIVEN_ARCHITECTURE.md#12-mandatory-hardware-floor-zero-fallback-branches";
        NOT_SETTLED: Warning,
            "The requested window has an incomplete update.",
            "Pending work or a failed projection prevented publication of a new settled frame.",
            "docs/ARCHITECTURE.md#the-cycle";
        APP_FAILED: Error,
            "An application operation panicked and the runtime stopped publishing updates.",
            "A panic can leave application values partially changed. Shut down this application and create a new one.",
            "docs/ARCHITECTURE.md#the-cycle";
        DUPLICATE_MODULE: Error,
            "The application registered more than one module with the same ID.",
            "Each registered module must declare a unique ID within the application.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        MODULE_INSTALL_FAILED: Error,
            "The application could not install a registered module.",
            "The module returned an error during installation.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        KEYCHAIN_ENTITLEMENT_MISSING: Error,
            "The Data Protection Keychain requires a Keychain access entitlement.",
            "Sign the application with a valid keychain-access-groups entitlement.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        PREPARED_APP_MISMATCH: Error,
            "The prepared application was mounted into a different runtime.",
            "Use the same application instance for preparation and mounting.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        MODULE_MANIFEST_INVALID: Error,
            "A module manifest could not be validated.",
            "Check the manifest schema and the type of every declared value.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        MODULE_VARIABLE_MISSING: Error,
            "A module manifest requires an application configuration value.",
            "Set the named variable in the module's table in octara.toml.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        MODULE_MANIFEST_CONFLICT: Error,
            "Two modules require different values for the same application setting.",
            "Resolve the conflicting module declarations before merging the manifests.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        APP_PACKAGE_INVALID: Error,
            "Application packaging configuration could not be validated.",
            "Check the application settings, asset paths, and platform declarations in octara.toml.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        BUNDLE_TOOL_MISSING: Error,
            "An external tool required to build the application bundle is unavailable.",
            "Install the tool named in the diagnostic and add it to PATH.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        BUNDLE_TOOL_FAILED: Error,
            "An external packaging tool could not finish.",
            "Check the tool output and whether the installed tool supports the target.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        BUNDLE_WEB_UNOPTIMIZED: Warning,
            "The Web bundle contains unoptimized WebAssembly.",
            "Install Binaryen to optimize the generated WebAssembly with wasm-opt.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        NATIVE_VIEW_MOUNT_FAILED: Warning,
            "A registered native view could not mount.",
            "Its factory is unavailable on this host or could not create the view.",
            "docs/ARCHITECTURE.md#windows-native-views-and-modules";
        MISSING_THEME_TOKEN: Warning,
            "An element references a token missing from its theme.",
            "The active theme does not define a value for that token.",
            "docs/ARCHITECTURE.md#component-behavior-and-appearance";
        ELEMENT_CONTENT: Error,
            "An operation is incompatible with the target's content or ownership.",
            "Atomic content has a specific node kind, and authored children may only be placed in containers.",
            "docs/ARCHITECTURE.md#the-cycle";
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn registry_codes_are_unique_and_diagnostics_round_trip_by_id() {
        let mut ids = HashSet::new();
        for code in codes::ALL {
            assert!(ids.insert(code.id), "duplicate diagnostic code {code}");
            assert_eq!(codes::lookup(code.id), Some(*code));
        }
        let diagnostic = Diagnostic::new(&codes::STALE_TARGET, "target's tree was replaced");
        let value = serde_json::to_value(&diagnostic).unwrap();
        assert_eq!(value["code"], "STALE_TARGET");
        assert_eq!(serde_json::from_value::<Diagnostic>(value).unwrap(), diagnostic);
    }
}
