use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{extern_class, extern_methods};
use objc2_foundation::{NSError, NSObject, NSString};
use octara::channel;
use octara::module::ModuleError;

use crate::biometrics::{Authentication, BiometricCapability, BiometricKind};

const BIOMETRICS_ONLY: isize = 1;

#[link(name = "LocalAuthentication", kind = "framework")]
unsafe extern "C" {}

extern_class!(
    // SAFETY: LocalAuthentication declares LAContext as an NSObject subclass.
    #[unsafe(super(NSObject))]
    struct LAContext;
);

impl LAContext {
    extern_methods!(
        #[unsafe(method(new))]
        #[unsafe(method_family = new)]
        fn new() -> Retained<Self>;

        #[unsafe(method(canEvaluatePolicy:error:_))]
        #[unsafe(method_family = none)]
        fn can_evaluate(&self, policy: isize) -> Result<(), Retained<NSError>>;

        #[unsafe(method(biometryType))]
        #[unsafe(method_family = none)]
        fn biometry_type(&self) -> isize;

        #[unsafe(method(setLocalizedFallbackTitle:))]
        #[unsafe(method_family = none)]
        fn set_fallback_title(&self, title: &NSString);

        #[unsafe(method(evaluatePolicy:localizedReason:reply:))]
        #[unsafe(method_family = none)]
        fn evaluate(&self, policy: isize, reason: &NSString, completion: &DynBlock<dyn Fn(Bool, *mut NSError)>);

        #[unsafe(method(invalidate))]
        #[unsafe(method_family = none)]
        fn invalidate(&self);
    );
}

struct Evaluation(Retained<LAContext>);

impl Drop for Evaluation {
    fn drop(&mut self) {
        self.0.invalidate();
    }
}

pub(crate) fn capability() -> BiometricCapability {
    let context = LAContext::new();
    let available = context.can_evaluate(BIOMETRICS_ONLY);
    let kind = match context.biometry_type() {
        1 => BiometricKind::Fingerprint,
        2 => BiometricKind::Face,
        _ => BiometricKind::Other,
    };
    match available.as_ref().map_err(|error| error.code()) {
        Ok(()) => BiometricCapability::Available(kind),
        Err(-7) => BiometricCapability::NotEnrolled(kind),
        Err(-8) => BiometricCapability::LockedOut(kind),
        Err(-1004) => BiometricCapability::Restricted,
        Err(_) => BiometricCapability::Unavailable,
    }
}

pub(crate) async fn authenticate(reason: String) -> Result<Authentication, ModuleError> {
    let evaluation = Evaluation(LAContext::new());
    evaluation.0.can_evaluate(BIOMETRICS_ONLY).map_err(|error| authentication_error(Some(&error)))?;
    evaluation.0.set_fallback_title(&NSString::from_str(""));

    let (sender, mut receiver) = channel();
    let callback = RcBlock::new(move |verified: Bool, error: *mut NSError| {
        let result = if verified.as_bool() {
            Ok(Authentication::NativeVerified)
        } else {
            // SAFETY: LocalAuthentication supplies nil or a live NSError for the callback.
            Err(authentication_error(unsafe { error.as_ref() }))
        };
        let _ = sender.send(result);
    });
    evaluation.0.evaluate(BIOMETRICS_ONLY, &NSString::from_str(&reason), &callback);
    drop(callback);
    receiver.recv().await.unwrap_or(Err(ModuleError::Cancelled))
}

fn authentication_error(error: Option<&NSError>) -> ModuleError {
    // These values are the LAError enum from LocalAuthentication.
    match error.map(NSError::code) {
        Some(-2 | -3 | -4 | -9) => ModuleError::Cancelled,
        Some(-1 | -8 | -1004) => ModuleError::PermissionDenied,
        Some(-5 | -6 | -7 | -12 | -13) => ModuleError::Unavailable,
        _ => ModuleError::Failed("LocalAuthentication could not verify the device user".into()),
    }
}
