//! `OrreryConfigSchema` described as a flat list of fields, so `config.get` can hand the app
//! something to render a form from (#174). The form schema (`config-form-schema.ts`) is derived from
//! the same walk.

use orrery_protocol::{ConfigFormSchema, ConfigSchemaDescription};
use orrery_schema::Segment;

/// The whole config schema, flattened, in declaration order.
pub fn describe_config_schema() -> ConfigSchemaDescription {
    todo!("CONFIG: waits for SCHEMA's walkable schema")
}

/// Authoritative rich form metadata; no renderer schema copy and no plugin execution.
pub fn describe_config_form_schema() -> ConfigFormSchema {
    todo!("CONFIG: waits for SCHEMA's walkable schema")
}

/// A zod issue path turned into the dotted form a form places an error at:
/// `["hosts", 1, "transport"]` becomes `hosts[1].transport`.
///
/// It is the same spelling the schema description uses, with the index filled in - which is
/// what lets #175 line an error up with the field it drew. `#174`'s done-when is this
/// function: "a `config.set` with an invalid host transport returns the error at
/// `hosts[1].transport`".
pub fn dotted_path(path: &[Segment]) -> String {
    let mut out = String::new();
    for segment in path {
        match segment {
            Segment::Key(key) if out.is_empty() => out.push_str(key),
            Segment::Key(key) => {
                out.push('.');
                out.push_str(key);
            }
            Segment::Index(index) => out.push_str(&format!("[{index}]")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_schema::path;

    #[test]
    fn a_path_is_written_as_the_form_writes_it() {
        assert_eq!(dotted_path(&path!["hosts", 1, "transport"]), "hosts[1].transport");
        assert_eq!(dotted_path(&[]), "");
        assert_eq!(dotted_path(&path![0, "a", 2, 3]), "[0].a[2][3]");
    }
}
