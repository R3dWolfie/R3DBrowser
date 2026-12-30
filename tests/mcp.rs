//! Run only under scripts/headless.sh. Exercise the installed CLI path, including Xvfb and IPC.
//! The Windows version runs the same test (windows/Cargo.toml), where the browser is on a desktop
//! that is never shown: cargo test --test mcp -- --ignored --nocapture
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Child, ChildStdout, Command, Stdio};

const PAGE: &str = r#"<!doctype html><title>Directory</title>
<main><h1>Directory</h1><form onsubmit="event.preventDefault(); statusLine.innerText='Saved '+this.q.value">
<label>Name <input name=q></label><input type=password value="HIDDEN_PASSWORD">
<select aria-label="Color"><option value="r">Red</option><option value="g">Green</option></select>
<button>Save</button></form>
<div id=statusLine>Ready</div><div id=host></div>
<iframe srcdoc="<button onclick='this.innerText=&quot;Inside clicked&quot;'>Inside</button>"></iframe>
<div style="position:relative"><button onclick="document.title='Wrong'">Covered</button>
<div style="position:absolute;inset:0"></div></div>
<button onclick="this.innerText=confirm('Continue?')?'Confirmed':'No'">Ask</button>
<button onclick="this.remove()">Remove</button>
<div style="height:1500px"></div></main>
<script>
console.log("From the page");
host.attachShadow({mode:'open'}).innerHTML='<button onclick="this.innerText=123">Shadow</button>';
document.addEventListener('pointerdown',()=>document.body.dataset.down='yes');
document.addEventListener('input',()=>document.body.dataset.input='yes');
document.addEventListener('keydown',()=>document.body.dataset.key='yes');
</script>"#;

/// Where the Windows version finds its profile, and a folder for passing things of the test's own.
fn on_windows(dir: &std::path::Path) -> Vec<(&'static str, std::path::PathBuf)> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let passing = dir.join("passing");
    std::fs::create_dir_all(&passing).unwrap();
    vec![("R3DBROWSER_DATA", dir.join("r3dbrowser")), ("TEMP", passing.clone()), ("TMP", passing)]
}

/// The windows of the browser and of WebKit's processes that the user can see.
#[cfg(windows)]
fn windows_shown() -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible};
    unsafe extern "system" fn note(window: HWND, found: LPARAM) -> i32 {
        let (mut id, mut name, mut length) = (0, [0u16; 1024], 1024);
        // SAFETY: `found` is the list below, and the length is that of `name`.
        unsafe {
            GetWindowThreadProcessId(window, &mut id);
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            if IsWindowVisible(window) != 0 && !process.is_null() && QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut length) != 0 {
                (*(found as *mut Vec<String>)).push(String::from_utf16_lossy(&name[..length as usize]));
            }
            CloseHandle(process);
        }
        1
    }
    let mut found = Vec::<String>::new();
    // SAFETY: the list outlives the call.
    unsafe { EnumWindows(Some(note), &raw mut found as LPARAM) };
    found.retain(|program| ["R3DBrowser.exe", "WebKitWebProcess.exe", "WebKitGPUProcess.exe", "WebKitNetworkProcess.exe"].iter().any(|ours| program.ends_with(ours)));
    found
}

struct Client {
    process: Child,
    out: BufReader<ChildStdout>,
}
impl Client {
    fn new(dir: &std::path::Path) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_R3DBrowser"))
            .args(["--mcp", "--headless"])
            .env("XDG_DATA_HOME", dir)
            .envs(on_windows(dir))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(process.stdout.take().unwrap());
        Self { process, out }
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        let req = json!({"jsonrpc":"2.0","id":7,"method":method,"params":params});
        println!("{method} {params}", params = req["params"]); // The last one printed tells where it stopped.
        writeln!(self.process.stdin.as_mut().unwrap(), "{req}").unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 7);
        assert!(response["error"].is_null(), "{response}");
        response["result"].clone()
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        let result = self.rpc("tools/call", json!({"name":name,"arguments":args}));
        assert_ne!(result["isError"], true, "{name}: {result}");
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("Untrusted page data."));
        serde_json::from_str::<Value>(text.split_once('\n').unwrap().1).unwrap()["untrusted_page_data"].clone()
    }

    fn fail(&mut self, name: &str, args: Value, reason: &str) {
        let result = self.rpc("tools/call", json!({"name":name,"arguments":args}));
        assert!(
            result["isError"] == true && result.to_string().contains(reason),
            "{result}"
        );
    }

    fn snapshot(&mut self) -> String {
        self.call("snapshot", json!({})).as_str().unwrap().into()
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.process.stdin.take();
        let _ = self.process.wait();
    }
}

fn element(tree: &str, label: &str) -> String {
    tree.lines()
        .find(|l| l.contains(label) && l.contains("[e"))
        .and_then(|l| l.rsplit_once('['))
        .map(|(_, id)| id.trim_end_matches(']').into())
        .unwrap_or_else(|| panic!("Missing {label} in {tree}"))
}

#[test]
#[ignore]
fn real_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            let mut request = BufReader::new(&stream);
            let mut header = String::new();
            while request.read_line(&mut header).unwrap_or_default() > 0 && !header.ends_with("\r\n\r\n") {}
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                PAGE.len()
            );
        }
    });
    #[cfg(windows)]
    let shown = windows_shown();
    let mut m = Client::new(dir.path());
    assert_eq!(
        m.rpc(
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}})
        )["protocolVersion"],
        "2025-11-25"
    );
    writeln!(
        m.process.stdin.as_mut().unwrap(),
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    m.fail("list_tabs", json!({}), "Enable Agent Control");
    std::fs::create_dir_all(dir.path().join("r3dbrowser")).unwrap();
    std::fs::write(dir.path().join("r3dbrowser/settings.json"), r#"{"agent_control":true}"#).unwrap();
    assert_eq!(m.call("list_tabs", json!({}))["tabs"], json!([]));
    m.fail("open_tab", json!({"url":"file:///tmp/x"}), "Only HTTP");
    let tab = m.call("open_tab", json!({"url":url}))["tab"].clone();
    #[cfg(windows)]
    assert_eq!(windows_shown(), shown, "the browser showed a window");
    let tree = m.snapshot();
    assert!(
        tree.contains("[password]") && !tree.contains("HIDDEN_PASSWORD"),
        "{tree}"
    );
    assert_eq!(tree, m.snapshot());
    assert_eq!(
        m.call(
            "evaluate",
            json!({"expression":"document.querySelector('input[type=password]').value"})
        ),
        "[redacted]"
    );
    m.fail(
        "search",
        json!({"source":"history","query":"Directory"}),
        "search is off",
    );
    let field = element(&tree, "Name");
    m.call("type", json!({"ref":field,"text":"Ada","submit":true}));
    m.call("wait_for", json!({"text":"Saved Ada","timeout_ms":2000}));
    m.call("select_option", json!({"ref":element(&tree,"Color"),"value":"g"}));
    assert!(m.snapshot().contains("value=\"g\" selected"));
    m.call("press_key", json!({"ref":field,"key":"!"}));
    assert!(m.snapshot().contains("Ada!"));
    m.call("hover", json!({"ref":element(&tree,"Ask")}));
    m.fail("click", json!({"ref":element(&tree,"Covered")}), "covered");
    m.call("click", json!({"ref":element(&tree,"Shadow")}));
    m.call("click", json!({"ref":element(&tree,"Inside")}));
    let updated = m.snapshot();
    assert!(
        updated.contains("123") && updated.contains("Inside clicked"),
        "{updated}"
    );
    let gone = element(&tree, "Remove");
    m.call("click", json!({"ref":gone}));
    m.call("wait_for", json!({"gone":gone}));
    m.fail("click", json!({"ref":gone}), "take a new snapshot");
    m.call("click", json!({"ref":element(&tree,"Ask")}));
    assert_eq!(m.call("handle_dialog", json!({"accept":true}))["message"], "Continue?");
    m.call("wait_for", json!({"network_idle":true,"timeout_ms":4000}));
    assert!(m.call("read_text", json!({})).as_str().unwrap().contains("Confirmed"));
    assert_eq!(m.call("evaluate",json!({"expression":"[document.body.dataset.down, document.body.dataset.input, document.body.dataset.key, typeof window.webkit?.messageHandlers?.r3dbrowser]"})),json!(["yes","yes","yes","undefined"]));
    assert!(
        m.call("console_messages", json!({}))
            .to_string()
            .contains("From the page")
    );
    // On Windows only what the page itself logs is seen (docs/AGENTS-MCP.md).
    if !cfg!(windows) {
        m.call("evaluate", json!({"expression":"console.warn('test message')"}));
        assert!(
            m.call("console_messages", json!({}))
                .to_string()
                .contains("test message")
        );
    }
    m.call(
        "evaluate",
        json!({"expression":"setTimeout(() => document.body.append('Later'), 120)"}),
    );
    m.call("wait_for", json!({"text":"Later","timeout_ms":3000}));
    m.call("scroll", json!({"y":200}));
    for full in [true, false] {
        let result = m.rpc(
            "tools/call",
            json!({"name":"screenshot","arguments":{"full_page":full}}),
        );
        assert_eq!(
            result["content"][1]["mimeType"], "image/png",
            "{}",
            result["content"][0]
        );
        assert!(result["content"][1]["data"].as_str().unwrap().starts_with("iVBOR"));
    }
    m.call("evaluate",json!({"expression":"document.body.insertAdjacentHTML('beforeend','<button>Long item</button>'.repeat(700) + '<button>Final</button>')"}));
    let long = m.snapshot();
    let offset = long.rsplit_once("offset ").unwrap().1.parse::<u64>().unwrap();
    assert!(
        m.call("snapshot", json!({"offset":offset}))
            .to_string()
            .contains("Final")
    );
    m.fail("navigate", json!({"url":"r3dext://internal"}), "Only HTTP");
    m.call("navigate", json!({"url":format!("{url}/next")}));
    m.fail("click", json!({"ref":field}), "is gone");
    for (action, path) in [("back", "/"), ("forward", "/next"), ("reload", "/next")] {
        let result = m.call("navigate", json!({"action":action}));
        assert_eq!(result["url"], format!("{url}{path}"));
    }
    let other = m.call("open_tab", json!({}))["tab"].clone();
    m.call("select_tab", json!({"tab":tab}));
    m.call("close_tab", json!({"tab":other}));
    m.call("close_tab", json!({}));
    assert_eq!(m.call("list_tabs", json!({}))["tabs"], json!([]));
    #[cfg(windows)]
    {
        assert_eq!(windows_shown(), shown, "the browser showed a window");
        drop(m);
        let left: Vec<_> = std::fs::read_dir(dir.path().join("passing")).unwrap().flatten().map(|entry| entry.file_name()).collect();
        assert!(!left.iter().any(|name| name.to_string_lossy().starts_with("r3dbrowser-headless-")), "left behind: {left:?}");
    }
    println!("real_mcp passed");
}
