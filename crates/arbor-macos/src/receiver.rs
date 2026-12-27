//! Isolated debug-only document receiver for the NSWorkspace handoff test.
//! No UI preferences, arbitrary commands or caller-provided output paths.
use super::*;
use objc2_foundation::{NSArray, NSURL};
use std::{
    fs,
    io::{Read, Seek, Write},
    os::unix::fs::MetadataExt,
    time::Duration,
};

define_class!(
    // SAFETY: NSObject subclass without extra initializer requirements.
    #[unsafe(super=NSObject)]
    #[thread_kind=MainThreadOnly]
    #[ivars=PathBuf]
    struct Recipient;
    unsafe impl NSObjectProtocol for Recipient {}
    unsafe impl NSApplicationDelegate for Recipient {
        #[unsafe(method(application:openURLs:))]
        fn opened(&self, _: &NSApplication, urls: &NSArray<NSURL>) {
            assert_eq!(urls.count(), 1);
            let received = urls.objectAtIndex(0);
            assert!(received.isFileURL());
            let directory = self.ivars();
            let file = directory.join("atlas/README.md");
            assert_eq!(PathBuf::from(received.path().unwrap().to_string()), file);
            assert_eq!(file.canonicalize().unwrap(), file);
            // Check the opened descriptor against the test fixture's original
            // device and inode. Never truncate or follow a replacement.
            let mut out = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&file)
                .unwrap();
            let meta = out.metadata().unwrap();
            assert!(meta.is_file() && meta.nlink() == 1 && meta.len() == 12);
            assert_eq!(
                fs::read_to_string(directory.join("expected-receiver")).unwrap(),
                format!("{}:{}", meta.dev(), meta.ino())
            );
            let mut original = String::new();
            out.read_to_string(&mut original).unwrap();
            assert_eq!(original, "Atlas draft\n");
            out.rewind().unwrap();
            out.write_all(b"External README\n").unwrap();
            out.sync_all().unwrap();
            fs::File::create_new(directory.join("received")).unwrap();
            // Allow Launch Services to deliver its completion before exiting.
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(700));
                std::process::exit(0)
            });
        }
    }
);

const APP: &str = "Arbor Fixture Receiver.app";
const BINARY: &str = "ArborTestReceiver";

pub fn receiver_if_fixture() {
    let exe = std::env::current_exe().unwrap();
    if exe.file_name().is_none_or(|v| v != BINARY) {
        return;
    }
    let home = exe.ancestors().nth(4).unwrap();
    assert_eq!(exe, home.join(APP).join("Contents/MacOS").join(BINARY));
    assert!(home.join("expected-receiver").is_file());
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(10));
        std::process::exit(3)
    });
    let app = NSApplication::sharedApplication(mt());
    let this = Recipient::alloc(mt()).set_ivars(home.to_owned());
    // SAFETY: NSObject designated initialization on the main thread.
    let delegate: Retained<Recipient> = unsafe { msg_send![super(this), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
    std::process::exit(0)
}

pub fn install_receiver(home: &std::path::Path) {
    let file = home.join("atlas/README.md").symlink_metadata().unwrap();
    fs::write(
        home.join("expected-receiver"),
        format!("{}:{}", file.dev(), file.ino()),
    )
    .unwrap();
    let app = home.join(APP);
    let contents = app.join("Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    fs::copy(
        std::env::current_exe().unwrap(),
        contents.join("MacOS").join(BINARY),
    )
    .unwrap();
    fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.arbor.test.receiver.p{}</string>
<key>CFBundleName</key><string>Arbor Fixture Receiver</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleExecutable</key><string>{BINARY}</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSUIElement</key><true/>
<key>CFBundleDocumentTypes</key><array><dict>
<key>CFBundleTypeRole</key><string>Editor</string>
<key>LSHandlerRank</key><string>None</string>
<key>LSItemContentTypes</key><array><string>public.data</string></array>
</dict></array></dict></plist>"#,
            std::process::id()
        ),
    )
    .unwrap();
    assert!(
        std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(app)
            .status()
            .unwrap()
            .success()
    );
}
