mod acp_conformance;
mod acp_driver;
mod acp_live;
mod acp_map;
mod agy_live;
mod auth;
mod auth_live;
mod box_probe;
mod bundle_ready;
mod catalogue_fetch;
mod child_probe;
mod cli_conformance;
mod cli_driver;
mod cli_live;
mod cli_map;
mod contained_spawn;
mod docker_channel;
mod docker_host;
mod docker_launch;
mod docker_live;
mod docker_probe;
mod driver_contract;
mod estimator_live;
mod excerpt;
mod fake_conformance;
mod install;
mod install_live;
mod isolation_live;
mod launch;
mod loopback;
mod placement;
mod probe;
mod probe_live;
mod recorder;
mod recorder_live;
mod relay;
mod replay;
mod shell_quote;
mod ssh_channel;
mod ssh_docker_cli;
mod ssh_docker_host;
mod ssh_docker_live;
mod ssh_docker_probe;
mod ssh_host;
mod ssh_install;
mod ssh_launch;
mod ssh_live;
mod ssh_locator;
mod ssh_probe;
mod target_channel;
mod target_channel_local;
mod target_install;
mod tool_archive;
mod tool_manager;
mod tool_plan;
mod tool_seed;
mod tool_support;
#[path = "../../../../tests/rust/write_executable.rs"]
mod write_executable;

#[cfg(not(feature = "test-support"))]
#[test]
fn the_test_support_feature_is_off_so_most_of_this_binary_is_not_compiled() {
    panic!(
        "run with --features test-support (or --all-features): the gated modules compile to nothing without it"
    );
}
