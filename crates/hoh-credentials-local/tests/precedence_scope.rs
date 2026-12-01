mod support;

use hoh_launch_environment::LaunchEnvironmentSource::{Process, UserEnv};
use support::{boot_layered, config, layer, reference, resolved, temp_dir};

#[tokio::test]
async fn removing_one_saved_credential_reveals_its_own_environment_after_reopen() {
    let dir = temp_dir();
    let left_path = dir.path().join("left/credentials.yaml");
    let right_path = dir.path().join("right/credentials.yaml");
    let name = "DSH_SCOPED_PROVIDER_FIXTURE";
    let key = reference(name);
    let left_config = config(&left_path);
    let right_config = config(&right_path);
    let left_env = [
        layer(Process, None, &[(name, "left process")]),
        layer(UserEnv, Some("/left/.env"), &[(name, "left user")]),
    ];
    let right_env = [layer(UserEnv, Some("/right/.env"), &[(name, "right user")])];

    let left = boot_layered(left_config.clone(), &left_env).await;
    let right = boot_layered(right_config.clone(), &right_env).await;
    let l = left.credentials();
    let r = right.credentials();
    for (store, value) in [(&l, "left stored"), (&r, "right stored")] {
        store.set(&key, value).await.unwrap();
        assert_eq!(
            resolved(&**store, name).await,
            Some((value.into(), "file".into()))
        );
    }

    l.unset(&key).await.unwrap();
    left.shutdown().await;
    right.shutdown().await;

    let left = boot_layered(left_config.clone(), &left_env).await;
    let right = boot_layered(right_config, &right_env).await;
    assert_eq!(
        resolved(&*left.credentials(), name).await,
        Some(("left process".into(), "env".into()))
    );
    assert_eq!(
        resolved(&*right.credentials(), name).await,
        Some(("right stored".into(), "file".into()))
    );
    left.shutdown().await;
    right.shutdown().await;

    let left_without_process = boot_layered(left_config, &left_env[1..]).await;
    assert_eq!(
        resolved(&*left_without_process.credentials(), name).await,
        Some(("left user".into(), "user-env".into()))
    );
    left_without_process.shutdown().await;
}
