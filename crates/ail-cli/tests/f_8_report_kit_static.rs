use ail_desk::{Desk, DeskConfig, Plane};
use ail_testkit::{http_get, temp_dir, write_desk_toml};

const DESK_TOML: &str = "[listen]\ncontrol = [\"127.0.0.1:0\"]\nreadonly = [\"127.0.0.1:0\"]\nshare = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";
const KIT: [&str; 3] = [
    "/plugins/shell/static/sdk.js",
    "/plugins/shell/static/kit/review.js",
    "/plugins/shell/static/kit/present.js",
];

#[tokio::test(flavor = "multi_thread")]
async fn f_8_share_html_is_gone_and_the_built_report_kit_is_served_on_every_plane() {
    let root = temp_dir();
    let desk_dir = root.path().join("desk");
    write_desk_toml(&desk_dir, DESK_TOML);
    let mut config = DeskConfig::load(&desk_dir, "dev-f8-report-kit").expect("load desk.toml");
    config.ui = ail_cli::embedded_ui();
    let desk = Desk::start(config).await.expect("start the desk");
    for plane in [Plane::Control, Plane::Readonly, Plane::Share] {
        let addr = desk.addrs(plane)[0];
        let gone = http_get(addr, "/plugins/shell/static/share.html").await;
        assert_eq!(gone.status, 404, "{plane:?} still serves share.html: {}", gone.body);
        for path in KIT {
            let kit = http_get(addr, path).await;
            assert_eq!(kit.status, 200, "{plane:?} {path}: {}", kit.body);
            assert!(!kit.body.contains("XMLHttpRequest"), "{plane:?} {path} still makes synchronous requests");
        }
    }
    desk.shutdown().await.expect("shut down the desk");
}
