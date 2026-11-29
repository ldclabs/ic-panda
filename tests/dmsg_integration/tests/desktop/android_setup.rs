use super::{Env, Options};
use std::process::Command;

/// Runs the installed QA instrumentation over loopback against disposable canisters.
#[test]
#[ignore = "requires the Android QA and test APKs, DMSG_TEST_ANDROID_SERIAL, adb, PocketIC and the local relay"]
fn android_recovers_workspace_creation_on_device() {
    let serial = std::env::var("DMSG_TEST_ANDROID_SERIAL").unwrap();
    let env = Env::launch(
        "android-account-setup",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    let ic = env.ic_proxy.as_ref().unwrap();
    let port = |url: &str| {
        reqwest::Url::parse(url)
            .unwrap()
            .port()
            .unwrap()
            .to_string()
    };
    let ic_port = port(&ic.origin);
    let relay_port = port(&env.relay);
    let adb = |args: &[&str]| {
        Command::new("adb")
            .args(["-s", &serial])
            .args(args)
            .output()
            .unwrap()
    };
    let sockets = [format!("tcp:{ic_port}"), format!("tcp:{relay_port}")];
    for socket in &sockets {
        assert!(
            adb(&["reverse", "--no-rebind", socket, socket])
                .status
                .success()
        );
    }
    let run = |seed: &str, persistent: bool| {
        if !persistent {
            ic.lose_next("POST", &format!("/canister/{}/call", env.deployment.user));
        }
        for _ in 0..if persistent { 9 } else { 3 } {
            ic.lose_next("IC_QUERY", "unlock_secret");
        }
        let result = adb(&[
            "shell",
            "am",
            "instrument",
            "-w",
            "-e",
            "class",
            "net.dmsg.android.AccountSetupTest#creationUsesTheSavedRegistration",
            "-e",
            "setupIcPort",
            &ic_port,
            "-e",
            "setupRelayPort",
            &relay_port,
            "-e",
            "setupHandle",
            &env.deployment.handle.to_text(),
            "-e",
            "setupRootKey",
            &env.deployment.root_key_hex,
            "-e",
            "setupSeed",
            seed,
            "-e",
            "persistentOutage",
            if persistent { "true" } else { "false" },
            "net.dmsg.android.qa.test/androidx.test.runner.AndroidJUnitRunner",
        ]);
        let output = String::from_utf8_lossy(&result.stdout);
        println!("{output}");
        result.status.success() && output.contains("OK (1 test)") && ic.pending() == 0
    };
    let passed = run("65", false) && run("66", true);
    for socket in &sockets {
        assert!(adb(&["reverse", "--remove", socket]).status.success());
    }
    assert!(
        passed,
        "Android workspace creation failed or left an injected fault unused"
    );
}
