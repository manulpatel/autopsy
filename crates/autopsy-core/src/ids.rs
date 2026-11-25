//! Typed names. A `ServiceId` can't be confused with any other string.

use serde::{Deserialize, Serialize};

/// The OpenTelemetry `service.name` of a service, e.g. "payment".
///
/// `Ord` lets us keep services in a `BTreeMap`, which always iterates in
/// sorted order. That keeps every report deterministic.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)] // In JSON this is just a plain string, not {"0": "..."}.
pub struct ServiceId(String);

impl ServiceId {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A directed call edge: `caller` made a request to `callee`.
///
/// Field order matters for `Ord`: edges sort by caller first, then callee.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EdgeKey {
    pub caller: ServiceId,
    pub callee: ServiceId,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_ids_sort_alphabetically() {
        let mut v = [
            ServiceId::new("payment"),
            ServiceId::new("cart"),
            ServiceId::new("checkout"),
        ];
        v.sort();
        let names: Vec<&str> = v.iter().map(ServiceId::as_str).collect();
        assert_eq!(names, ["cart", "checkout", "payment"]);
    }

    #[test]
    fn edges_sort_by_caller_then_callee() {
        let e = |a: &str, b: &str| EdgeKey {
            caller: ServiceId::new(a),
            callee: ServiceId::new(b),
        };
        let mut v = vec![
            e("checkout", "payment"),
            e("checkout", "cart"),
            e("cart", "db"),
        ];
        v.sort();
        assert_eq!(
            v,
            vec![
                e("cart", "db"),
                e("checkout", "cart"),
                e("checkout", "payment")
            ]
        );
    }
}
