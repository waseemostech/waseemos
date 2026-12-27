use std::collections::BTreeSet;
use waseemos_agent::tools::ToolRegistry;
use waseemos_config::schema::MediaToolsConfig;

#[test]
fn readme_registered_tool_table_matches_real_registry() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("agent crate must live under workspace crates/");
    let readme = std::fs::read_to_string(root.join("README.md")).expect("read README.md");
    let block = readme
        .split("<!-- tool-table:start -->")
        .nth(1)
        .and_then(|tail| tail.split("<!-- tool-table:end -->").next())
        .expect("README tool table markers must exist");
    let mut documented: BTreeSet<String> = block
        .lines()
        .filter_map(|line| line.strip_prefix('|'))
        .filter_map(|row| row.split('|').next())
        .filter_map(|cell| {
            cell.split('`')
                .nth(1)
                .map(|name| name.split_whitespace().next().unwrap_or(name).to_owned())
        })
        .collect();

    let workspace = tempfile::tempdir().expect("create isolated workspace");
    let mut registry =
        ToolRegistry::for_workspace(workspace.path(), true).expect("build real tool registry");
    if !cfg!(windows) {
        documented.remove("desktop");
    }
    let media = MediaToolsConfig {
        enabled: true,
        ..MediaToolsConfig::default()
    };
    registry.configure_media(&media);
    let registered: BTreeSet<String> = registry
        .definitions()
        .into_iter()
        .map(|definition| definition.name)
        .collect();
    assert_eq!(
        documented, registered,
        "README registered-tool table drifted"
    );
}
