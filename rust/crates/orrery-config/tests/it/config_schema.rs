//! The configuration schema as the settings form gets it.

use orrery_config::config_form_schema::describe_config_form_schema;
use orrery_config::config_schema::describe_config_schema;
use orrery_vectors::{Answer, load};

#[test]
fn the_flat_description_is_typescripts() {
    load("config/schema.flat").check(|_| Answer::json(&describe_config_schema()));
}

#[test]
fn the_form_schema_is_typescripts() {
    load("config/schema.form").check(|_| Answer::json(&describe_config_form_schema()));
}
