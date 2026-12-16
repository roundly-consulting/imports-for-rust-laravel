//! The crate follows the package rules.

const DIR: &str = env!("CARGO_MANIFEST_DIR");

#[test]
fn runtime_dependencies_follow_the_policy() {
    // `rsa` comes with crypto (key generation only, owner D10).
    testing_for_rust_laravel::deps::assert_runtime_deps_allowed(DIR, &["async-trait", "rsa", "p384", "p521"]);
}

#[test]
fn the_manifest_keeps_the_package_rules() {
    testing_for_rust_laravel::manifest::assert_manifest_conforms(DIR);
}

#[test]
fn every_language_has_the_same_lines() {
    // `booleans` is the PHP twin's word list for yes/no cells, not a line: each locale has its own.
    let problems: Vec<String> =
        testing_for_rust_laravel::lang::problems(&std::path::Path::new(DIR).join("resources/lang"), &["en", "sk"])
            .into_iter()
            .filter(|problem| !(problem.contains("`booleans.") && problem.ends_with("is not a string")))
            .collect();
    assert!(
        problems.is_empty(),
        "the language files differ:\n{}",
        problems.join("\n")
    );
}

#[test]
fn the_manager_reaches_every_action() {
    testing_for_rust_laravel::api::assert_manager_reaches_every_action(DIR, 18);
}
