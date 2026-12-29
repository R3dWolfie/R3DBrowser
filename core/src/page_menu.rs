//! What the menu of a right click in a page has besides WebKit's own entries, and what each of
//! those does. Every version of the browser arranges the menu its WebKit made with this.
use crate::summarize;
use crate::sync::devices::{Device, sendable};

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// In the background, as a middle click does.
    NewTab(String),
    NewWindow(String),
    PrivateWindow(String),
    SearchSelection,
    SavePage,
    Print,
    Screenshot,
    /// With the address of the video that was clicked.
    PictureInPicture(Option<String>),
    /// A link, to the device with this number, with the link's text for a title.
    Send { device: String, link: String, title: String },
    Qr(String),
    Summarize(String),
}

/// An entry of WebKit's that some of ours come after.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum After {
    VideoFullscreen,
    /// Copying what is selected, not only being able to copy.
    CopySelection,
    Reload,
}

/// The entries to put first, for what was clicked.
pub fn first_entries(link: Option<&str>, image: Option<&str>, media: Option<&str>, private: bool) -> Vec<(&'static str, Command)> {
    let mut entries = Vec::new();
    if let Some(link) = link {
        entries.push(("Open Link in New Tab", Command::NewTab(link.into())));
        entries.push((if private { "Open Link in New Private Window" } else { "Open Link in New Window" }, Command::NewWindow(link.into())));
        if !private {
            entries.push(("Open Link in Private Window", Command::PrivateWindow(link.into())));
        }
    }
    if let Some(image) = image {
        entries.push(("Open Image in New Tab", Command::NewTab(image.into())));
    }
    if let Some(media) = media {
        entries.push(("Open Media in New Tab", Command::NewTab(media.into())));
    }
    entries
}

type LinkEntries = (Vec<(String, Command)>, Vec<(&'static str, Command)>);

/// What a link's menu offers for passing it on: the devices to send it to, which get a submenu
/// of their own with the QR code, and the entries next to that. Nothing for what is no web page,
/// and no summary of a page Kagi could not reach.
pub fn link_entries(link: &str, title: &str, devices: &[Device]) -> LinkEntries {
    if !sendable(link) {
        return (vec![], vec![]);
    }
    let send = |device: &Device| (device.label().to_string(), Command::Send { device: device.id.clone(), link: link.into(), title: title.into() });
    let mut to: Vec<_> = devices.iter().map(send).collect();
    let mut beside = vec![];
    // Without a device to send to, the code stands by itself.
    if to.is_empty() {
        beside.push(("QR Code for Link", Command::Qr(link.into())));
    } else {
        to.push(("QR Code for Link".into(), Command::Qr(link.into())));
    }
    if summarize::public(link) {
        beside.push(("Summarize Link with Kagi", Command::Summarize(link.into())));
    }
    (to, beside)
}

/// The entries that follow one of WebKit's own.
pub fn entries_after(entry: After, search_engine: &str, media: Option<&str>) -> Vec<(String, Command)> {
    match entry {
        // WebKit offers this for a video and not for sound alone.
        After::VideoFullscreen => vec![("Picture-in-Picture".into(), Command::PictureInPicture(media.map(Into::into)))],
        After::CopySelection => vec![(format!("Search {search_engine} for Selection"), Command::SearchSelection)],
        After::Reload => vec![("Save Page As…".into(), Command::SavePage), ("Print…".into(), Command::Print), ("Screenshot of Whole Page".into(), Command::Screenshot)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_images_and_selections_get_their_entries() {
        let labels = |entries: Vec<(&'static str, Command)>| entries.into_iter().map(|e| e.0).collect::<Vec<_>>();
        assert_eq!(
            labels(first_entries(Some("https://a.test/"), None, None, false)),
            ["Open Link in New Tab", "Open Link in New Window", "Open Link in Private Window"]
        );
        // A private window opens nothing in a normal one.
        let private = first_entries(Some("https://a.test/"), Some("https://a.test/i.png"), None, true);
        assert_eq!(private[1], ("Open Link in New Private Window", Command::NewWindow("https://a.test/".into())));
        assert_eq!(labels(private), ["Open Link in New Tab", "Open Link in New Private Window", "Open Image in New Tab"]);
        assert!(first_entries(None, None, None, false).is_empty());

        assert_eq!(entries_after(After::CopySelection, "Kagi", None)[0].0, "Search Kagi for Selection");
        assert_eq!(entries_after(After::Reload, "", None)[0].1, Command::SavePage);
        let video = entries_after(After::VideoFullscreen, "", Some("https://a.test/v.webm"));
        assert_eq!(video, [("Picture-in-Picture".to_string(), Command::PictureInPicture(Some("https://a.test/v.webm".into())))]);
    }

    #[test]
    fn a_link_can_be_sent_on_shown_as_a_code_and_summarized() {
        let device = |id: &str, name: &str| Device { id: id.into(), name: name.into(), seen: 0, current: false };
        let labels = |entries: &[(&'static str, Command)]| entries.iter().map(|e| e.0).collect::<Vec<_>>();
        // No account, or a private window: the code and the summary, and no submenu.
        let (to, beside) = link_entries("https://a.example/page", "A Page", &[]);
        assert!(to.is_empty());
        assert_eq!(labels(&beside), ["QR Code for Link", "Summarize Link with Kagi"]);
        // With other devices, each is listed, an unnamed one too, and the code goes with them.
        let (to, beside) = link_entries("https://a.example/page", "A Page", &[device("1", "Laptop"), device("2", "")]);
        assert_eq!(to.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["Laptop", "Unnamed device", "QR Code for Link"]);
        assert_eq!(to[0].1, Command::Send { device: "1".into(), link: "https://a.example/page".into(), title: "A Page".into() });
        assert_eq!(beside, [("Summarize Link with Kagi", Command::Summarize("https://a.example/page".into()))]);
        // A page on this computer or the local network can be sent to one's own devices, and
        // is not Kagi's to fetch.
        let (to, beside) = link_entries("http://192.168.1.1/admin", "", &[device("1", "Laptop")]);
        assert_eq!((to.len(), beside.len()), (2, 0));
        assert_eq!(labels(&link_entries("http://localhost:3000/", "", &[]).1), ["QR Code for Link"]);
        // What is no web page gets none of it.
        for link in ["javascript:void(0)", "mailto:wolf@example.com", "file:///etc/hosts"] {
            assert_eq!(link_entries(link, "", &[device("1", "Laptop")]), (vec![], vec![]), "{link}");
        }
    }
}
