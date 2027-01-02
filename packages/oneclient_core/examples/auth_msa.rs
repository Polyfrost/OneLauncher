use std::process::Command;

use oneclient_auth::{AuthError, LoginPageCopy};
use oneclient_core::{LauncherResult, dev, logger};

#[tokio::main]
async fn main() -> LauncherResult<()> {
    logger::init_debug()?;
    let state = dev::initialize().await?;

    let page_copy = LoginPageCopy {
        waiting_heading: "Waiting".into(),
        waiting_body: "Finish signing in".into(),
        success_heading: "Signed in".into(),
        success_body: "Return to the terminal".into(),
        failed_heading: "Failed".into(),
        failed_body: "Run the example again".into(),
    };
    let mut session = state.auth.begin_microsoft_login(page_copy).await?;

    let account = loop {
        println!("Sign in with EITHER method:\n");
        println!("  Browser: opening {}", session.browser.auth_url);
        try_open_browser(&session.browser.auth_url);
        println!(
            "  Device code: go to {} and enter {}\n",
            session.device.verification_uri, session.device.user_code
        );

        println!("Waiting for you to sign in...");
        match state.auth.finish_microsoft_login(session).await {
            Err(AuthError::ChildAccountSignIn(next)) => {
                println!("Child account: Microsoft needs a second sign-in.\n");
                session = *next;
            }
            res => break res?,
        }
    };

    println!(
        "Signed in as {} ({})\n  token expires: {}",
        account.username, account.id, account.expires
    );
    println!(
        "Account saved to {}",
        oneclient_common::paths::auth_file()?.display()
    );

    Ok(())
}

fn try_open_browser(url: &str) {
    let result = if cfg!(target_os = "windows") {
        Command::new("cmd").args(["/C", "start", "", url]).spawn()
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg(url).spawn()
    } else {
        Command::new("xdg-open").arg(url).spawn()
    };

    match result {
        Ok(_) => println!("Opened verification page in your default browser.\n"),
        Err(err) => {
            println!(
                "Could not open browser automatically ({err}). Open the URL above manually.\n"
            );
        }
    }
}
