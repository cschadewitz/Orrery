//! packages/daemon/test/ui-data-canary-1968.test.ts
//!
//! The canary: secrets planted in launch variables, agent output, artifact bodies, error text,
//! completion messages, wait details, plan decisions and risks, and an agent's command line never
//! appear in any binding's answer, for any source, as the principal who may read everything.
//!
//! And the allowlist itself: an answer carries the fields its catalog entry declares and nothing
//! else, whatever the read model holds beside them.

mod projection_by_allowlist {
    use orrery_base::{Json, json};
    use orrery_js::json::to_value;
    use orrery_js::string;
    use orrery_protocol::agent_ui_catalog::{UiDataShape, UiFieldType, UiShapeDefinition};
    use orrery_protocol::agent_ui_limits::UI_DATA_LIMITS;
    use orrery_protocol::ui_data_source;
    use orrery_ui::data::{project_row, typed_cell, value_at};
    use pretty_assertions::assert_eq;

    fn shape() -> &'static UiShapeDefinition {
        ui_data_source("runs.list").unwrap().shape(UiDataShape::Rows).unwrap()
    }

    /// The cell on the wire, or nothing when the value does not fit.
    fn cell(r#type: UiFieldType, value: Json, name: Option<Json>) -> Option<Json> {
        typed_cell(r#type, Some(&value), name.as_ref()).map(|cell| to_value(&cell))
    }

    #[test]
    fn drops_everything_the_shape_does_not_name_whatever_the_model_holds() {
        let row = project_row(
            shape(),
            &json!({
                "id": "run_1",
                "name": "Checkout",
                "status": "running",
                "workflowId": "ai-sdlc",
                "waitingDetail": "secret detail",
                "error": { "code": "E_X", "message": "secret message" },
                "vars": { "token": "secret" },
                "operations": { "cancel": true },
                "__proto__": { "polluted": true },
            }),
        );
        let expected = json!({
            "run": { "id": "run_1", "name": "Checkout" },
            "status": "running",
            "workflowId": "ai-sdlc",
            "errorCode": "E_X",
        });
        assert_eq!(to_value(&row), expected);
    }

    #[test]
    fn leaves_out_a_value_that_does_not_fit_its_declared_type_instead_of_passing_it_along() {
        let row = project_row(
            shape(),
            &json!({
                "id": { "toString": "run_1" },
                "status": "exploded",
                "workflowId": 7,
                "createdAt": "not a time",
                "startedAt": "2026-12-10T00:00:00.000Z",
                "durationMs": -5,
                "workItem": { "id": "", "title": "x" },
            }),
        );
        assert_eq!(to_value(&row), json!({ "startedAt": "2026-12-10T00:00:00.000Z" }));
        assert_eq!(cell(UiFieldType::Count, json!(1.5), None), None);
        // `Number.MAX_SAFE_INTEGER + 2`
        assert_eq!(cell(UiFieldType::Count, json!(9_007_199_254_740_993_i64), None), None);
        // A JSON number is never infinite; what JavaScript's reader makes of `1e999` is `null` here.
        assert_eq!(cell(UiFieldType::Duration, Json::Null, None), None);
        assert_eq!(cell(UiFieldType::Id, json!("x".repeat(513)), None), None);
        assert_eq!(cell(UiFieldType::Health, json!("running"), None), None);
        assert_eq!(cell(UiFieldType::Schedule, json!("ready"), None), Some(json!("ready")));
    }

    #[test]
    fn makes_engine_recorded_text_inert_one_line_no_invisible_characters_cut_to_the_bound() {
        let hostile = format!("line one\nline two\u{202e}\u{200b}\u{0007} {}", "x".repeat(400));
        let written = cell(UiFieldType::Text, json!(hostile), None).unwrap();
        let written = written.as_str().unwrap();
        assert!(string::len(written) as i64 <= UI_DATA_LIMITS.cell_chars);
        for bad in ["\n", "\u{202e}", "\u{200b}", "\u{0007}"] {
            assert!(!written.contains(bad), "{bad:?}");
        }
        assert!(written.starts_with("line one line two"));
        let name = json!(format!("Deploy\u{202e}\n{}", "y".repeat(400)));
        let named = cell(UiFieldType::Id, json!("run_1"), Some(name)).unwrap();
        assert_eq!(named["id"], json!("run_1"));
        let name = named["name"].as_str().unwrap();
        assert!(string::len(name) as i64 <= UI_DATA_LIMITS.cell_chars);
        assert!(!name.contains(['\n', '\u{202e}']));
        // A name that is nothing but invisible characters is no name.
        let nameless = cell(UiFieldType::Id, json!("run_1"), Some(json!("\u{200b}\u{200b}")));
        assert_eq!(nameless, Some(json!({ "id": "run_1" })));
    }

    #[test]
    fn reads_own_properties_only_a_path_through_a_prototype_or_an_array_answers_nothing() {
        assert_eq!(value_at(&json!({ "a": { "b": 1 } }), "a.b"), Some(&json!(1)));
        assert_eq!(value_at(&json!({}), "constructor.name"), None);
        assert_eq!(value_at(&json!({}), "__proto__"), None);
        assert_eq!(value_at(&json!({ "a": [1, 2] }), "a.length"), None);
        assert_eq!(value_at(&json!({ "a": [1, 2] }), "a.0"), None);
        assert_eq!(value_at(&json!("text"), "length"), None);
        assert_eq!(value_at(&Json::Null, "a"), None);
    }
}
