//! `packages/daemon/test/auth-device-fence.test.ts`: the audience fence (#472), the part that needs no
//! daemon. The walks over `/rpc`, `/socket` and the ingress listener, and pairing, are orrery-server's.

use std::collections::BTreeSet;

use orrery_auth::operations::{MOBILE_OPERATIONS, OPERATIONS, mobile_operation, operation};
use orrery_auth::principal::MobilePermission;
use orrery_protocol::generated::devices::{DEVICE_METHODS, DEVICE_PAIRING_METHODS};
use orrery_protocol::generated::mobile::MOBILE_METHODS;
use orrery_protocol::generated::mobile_files::MOBILE_FILE_METHODS;
use orrery_protocol::generated::mobile_push::MOBILE_PUSH_METHODS;
use pretty_assertions::assert_eq;

#[test]
fn names_only_inventoried_device_audience_methods_and_the_inventory_agrees_with_it() {
    let names: BTreeSet<&str> = MOBILE_OPERATIONS.iter().map(|(name, _)| *name).collect();
    let reads = [MOBILE_METHODS, MOBILE_FILE_METHODS, MOBILE_PUSH_METHODS].concat();
    let expected: BTreeSet<&str> = DEVICE_PAIRING_METHODS.iter().chain(&reads).copied().collect();
    assert_eq!(names, expected);
    assert_eq!(names.len(), MOBILE_OPERATIONS.len());
    for method in DEVICE_PAIRING_METHODS {
        assert_eq!(mobile_operation(method), Some(MobilePermission::Pair), "{method}");
    }
    for method in reads {
        assert_eq!(mobile_operation(method), Some(MobilePermission::Read), "{method}");
    }
    for (method, grant) in MOBILE_OPERATIONS {
        let spec = operation(method).unwrap();
        assert_eq!((spec.permission, spec.mobile), (None, Some(*grant)), "{method}");
    }
    for (method, spec) in OPERATIONS {
        if spec.mobile.is_some() {
            assert_eq!(mobile_operation(method), spec.mobile, "{method}");
        }
    }
    for method in DEVICE_METHODS {
        assert!(operation(method).is_some(), "{method}");
    }
}

#[test]
fn has_an_inventory_worth_walking() {
    let names: BTreeSet<&str> = OPERATIONS.iter().map(|(name, _)| *name).collect();
    assert_eq!(names.len(), OPERATIONS.len(), "a method is listed twice");
    assert!(names.len() > 100);
    for method in [
        "hello",
        "subscribe",
        "agents.ping",
        "operator.discover",
        "operator.page",
        "config.get",
    ] {
        assert!(names.contains(method), "{method}");
    }
}
