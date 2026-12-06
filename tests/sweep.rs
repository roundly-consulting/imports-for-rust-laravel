//! Fleet sweep pins: no panic outside an application.

use imports_for_rust_laravel::imports;
use package_toolkit_for_rust_laravel::app::NoApplication;

#[tokio::test]
async fn the_helper_is_an_error_outside_an_application() {
    let error = imports().await.err().unwrap_or_else(|| panic!("resolved"));
    assert_eq!(error.status(), 500);
    assert!(error.downcast_ref::<NoApplication>().is_some());
}
