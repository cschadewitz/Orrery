//! Which Claude Code a session runs (#1124): Orrery hashes the image of its own `claude` child and
//! compares it with the digest pinned for this SDK version and the Claude Code version its
//! preflight read. From packages/agents/test/claude-sdk-attestation-1124.test.ts.

#[cfg(target_os = "linux")]
mod linux;

use orrery_claude::attestation::*;
use orrery_js::json::parse;
use pretty_assertions::assert_eq;

use crate::support::repository;

#[test]
fn pins_the_sdk_version_the_adapter_depends_on() {
    let read = |path: &str| std::fs::read_to_string(repository().join(path)).unwrap();
    let package = parse(&read("packages/agents/package.json")).unwrap();
    assert_eq!(
        package["dependencies"]["@anthropic-ai/claude-agent-sdk"],
        CLAUDE_AGENT_SDK_VERSION
    );
    // The acceptance workflow installs a pinned Claude Code, and asserts it attests.
    let workflow = read(".github/workflows/claude-sdk-acceptance.yml");
    let installed = workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("CLAUDE_CODE_VERSION: "))
        .unwrap();
    assert!(CLAUDE_SDK_VERIFIED_PAIRS.iter().any(|p| p.claude_code == installed));
    // Every pinned pair names this SDK, and Linux x64 at least; and they are the TypeScript's own.
    let typescript = read("packages/agents/src/claude-sdk/attestation.ts");
    for pair in CLAUDE_SDK_VERIFIED_PAIRS.iter() {
        assert_eq!(pair.sdk, CLAUDE_AGENT_SDK_VERSION);
        let image = &pair.images["linux-x64"];
        assert!(image.len() == 64 && typescript.contains(&format!("\"linux-x64\": \"{image}\"")));
    }
}

#[test]
fn keeps_its_copies_in_the_persons_cache() {
    let dir = |cache: Option<&str>| claude_sdk_image_dir(|_| cache.map(str::to_owned)).unwrap();
    assert_eq!(dir(Some("/cache")), "/cache/orrery/claude-code");
    let home = orrery_sys::os::homedir().unwrap();
    for cache in [None, Some("relative"), Some("")] {
        assert_eq!(dir(cache), format!("{home}/.cache/orrery/claude-code"));
    }
}
