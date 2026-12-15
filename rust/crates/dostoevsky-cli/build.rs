use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=DOST_RELEASE_BUILD");
    println!("cargo:rerun-if-env-changed=DOST_RELEASE_COMMIT");
    if env::var_os("DOST_RELEASE_BUILD").is_some_and(|value| value == "1") {
        let commit = env::var("DOST_RELEASE_COMMIT").expect("release build requires DOST_RELEASE_COMMIT");
        assert!(
            commit.len() == 40
                && commit
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "DOST_RELEASE_COMMIT must be a full lowercase Git SHA-1"
        );
    }
}
