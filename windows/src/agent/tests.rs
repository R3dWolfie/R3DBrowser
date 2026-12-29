//! An agent at work, through the pipe and with real pages.
//! usage: cargo test -- --ignored --nocapture an_agent_drives_a_tab_through_the_pipe
use super::*;
use crate::accounts_tests::{click_at, field, go, passed, pause, serve, start, type_in, until};
use gtk::gio;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

/// A page with a form, a password that is already filled in, and a script that logs and asks.
fn site() -> String {
    serve(|path, _| {
        let query = path.split_once('?').map_or("", |(_, query)| query);
        let page = format!(
            "<!doctype html><title>Directory ?{query}</title><main><h1 style='margin-top:320px'>Directory</h1>\
            <form onsubmit=\"event.preventDefault(); statusLine.innerText='Saved '+this.q.value\">{name}{secret}\
            <button style='margin-top:20px'>Save</button></form><div id=statusLine>Ready</div>\
            <button onclick=\"this.innerText=confirm('Continue?')?'Confirmed':'No'\">Ask</button>\
            <a href='file:///C:/Windows/win.ini'>A file</a><div style='height:3000px'></div></main>\
            <script>console.log('From the page'); console.error('Went wrong', {{code: 7}});</script>",
            name = field("q", 0, "aria-label=Name"),
            secret = field("secret", 120, "type=password value=HIDDEN_PASSWORD aria-label=Secret"),
        );
        (String::new(), page)
    })
}

/// The adapter's side of the pipe, as `R3DBrowser --mcp` has it.
type Client = Arc<Mutex<std::fs::File>>;

/// One line of MCP through the code of the adapter. The main loop goes on meanwhile.
async fn rpc(client: &Client, method: &str, params: Value) -> Value {
    let (client, line) = (client.clone(), json!({"jsonrpc":"2.0","id":7,"method":method,"params":params}).to_string() + "\n");
    let answered = gio::spawn_blocking(move || {
        let mut out = Vec::new();
        protocol::serve(line.as_bytes(), &mut out, "test", |params| shared::exchange(&mut *client.lock().unwrap(), params)).unwrap();
        out
    });
    let response: Value = serde_json::from_slice(&answered.await.unwrap()).unwrap();
    assert!(response["error"].is_null(), "{method}: {response}");
    response["result"].clone()
}

/// Calls a tool that is to work. Gives what it answers, out of its wrapping for agents.
async fn call(client: &Client, name: &str, args: Value) -> Value {
    let result = rpc(client, "tools/call", json!({"name":name,"arguments":args})).await;
    assert_ne!(result["isError"], true, "{name}: {result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("Untrusted page data."), "{name}: {text}");
    serde_json::from_str::<Value>(text.split_once('\n').unwrap().1).unwrap()["untrusted_page_data"].clone()
}

/// Calls a tool that is to be refused, for this reason.
async fn refused(client: &Client, name: &str, args: Value, reason: &str) {
    let result = rpc(client, "tools/call", json!({"name":name,"arguments":args})).await;
    assert!(result["isError"] == true && result.to_string().contains(reason), "{name} was to fail with {reason:?}: {result}");
    println!("ok: {name} is refused: {reason}");
}

/// The ref that a snapshot gives the line with these words.
fn reference(snapshot: &str, words: &str) -> String {
    let line = snapshot.lines().find(|line| line.contains(words)).unwrap_or_else(|| panic!("no {words:?} in:\n{snapshot}"));
    line.rsplit_once('[').and_then(|(_, rest)| rest.strip_suffix(']')).unwrap_or_else(|| panic!("no ref in {line:?}")).to_string()
}

#[test]
#[ignore]
fn an_agent_drives_a_tab_through_the_pipe() {
    let (data, _app, browser) = start();
    let site = site();
    let app: Rc<Shared> = Rc::clone(&browser);
    glib::MainContext::default().block_on(async {
        // The user's own tab, which no agent is to see.
        browser.open("", true);
        go(&browser, &format!("{site}/?own")).await;
        let own = browser.current().unwrap();
        let no_browser = || -> Result<()> { anyhow::bail!("no pipe") };
        assert!(!app.settings.borrow().agent_control && pipe::connect(data.path(), no_browser).is_err());
        println!("ok: there is no pipe until agents are allowed");

        app.change(|settings| settings.agent_control = true);
        let client: Client = Arc::new(Mutex::new(pipe::connect(data.path(), no_browser).expect("the pipe is there once agents are allowed")));
        println!("ok: the pipe is there, and it is this user's");
        let tools = rpc(&client, "tools/list", json!({})).await["tools"].as_array().unwrap().clone();
        let names: Vec<&str> = tools.iter().filter_map(|tool| tool["name"].as_str()).collect();
        assert_eq!(names.len(), 19, "{names:?}");
        assert!(["list_tabs", "open_tab", "navigate", "snapshot", "type", "evaluate", "console_messages", "handle_dialog", "search"].iter().all(|name| names.contains(name)), "{names:?}");
        println!("ok: the tools are listed: {}", names.join(" "));

        let listed = call(&client, "list_tabs", json!({})).await;
        let agent = listed["agent"].as_u64().unwrap() as u32;
        assert_eq!(listed["tabs"], json!([]), "the user's tab is not the agent's");
        refused(&client, "snapshot", json!({}), "No matching controlled tab").await;
        refused(&client, "search", json!({"source":"history","query":"Directory"}), "search is off").await;
        refused(&client, "open_tab", json!({"url":"file:///C:/Windows/win.ini"}), "Only HTTP and HTTPS").await;
        println!("ok: agent {agent} has no tab, and no way to one that is not its own");

        let opened = call(&client, "open_tab", json!({"url":format!("{site}/?agent")})).await;
        assert_eq!((opened["url"].as_str(), opened["dialog"].as_bool()), (Some(format!("{site}/?agent").as_str()), Some(false)), "{opened}");
        let id = opened["tab"].as_u64().unwrap();
        let tab = browser.current().unwrap();
        assert!(!Rc::ptr_eq(&tab, &own) && tab.accounts.agent.controlled() && !own.accounts.agent.controlled());
        println!("ok: the agent opened tab {id} and loaded a page in it");
        until("the bar says that the tab is controlled", || browser.accounts.agent.bar.is_revealed() && browser.accounts.agent.bar.is_mapped()).await;
        until("the page's title is known", || browser.current().unwrap().view().is_some_and(|view| view.title() == "Directory ?agent")).await;
        until("the tab is marked", || tab.page().indicator_icon().is_some() && tab.page().indicator_tooltip() == "An agent controls this tab").await;
        let (ordinary, driven) = (own.view().unwrap().process(), tab.view().unwrap().process());
        assert!(browser.engine().drives_pages() && ordinary != 0 && driven != 0 && ordinary != driven, "processes {ordinary} and {driven}");
        println!("ok: its page is in process {driven}, the user's in {ordinary}");
        let listed = call(&client, "list_tabs", json!({})).await;
        assert_eq!((listed["tabs"].as_array().unwrap().len(), &listed["tabs"][0]["tab"], &listed["tabs"][0]["selected"]), (1, &json!(id), &json!(true)), "{listed}");

        let snapshot = call(&client, "snapshot", json!({})).await.as_str().unwrap().to_string();
        assert!(snapshot.contains("heading \"Directory\"") && snapshot.contains("[password]") && !snapshot.contains("HIDDEN_PASSWORD"), "{snapshot}");
        println!("ok: a snapshot shows the page, and of the password only that there is one");
        let text = call(&client, "read_text", json!({})).await.as_str().unwrap().to_string();
        assert!(text.contains("Directory") && text.contains("Ready") && !text.contains("HIDDEN_PASSWORD"), "{text}");
        assert_eq!(call(&client, "evaluate", json!({"expression":"document.querySelector('#secret').value"})).await, "[redacted]");
        assert_eq!(call(&client, "evaluate", json!({"expression":"document.title + ' ' + (1 + 1)"})).await, "Directory ?agent 2");
        println!("ok: the page is read, and a script that reads the password gets it blacked out");

        call(&client, "type", json!({"ref":reference(&snapshot, "\"Name\""),"text":"Ada","submit":true})).await;
        call(&client, "wait_for", json!({"text":"Saved Ada"})).await;
        println!("ok: the agent typed into a field and sent the form");
        // What the user types arrives in the page, but not in a password field while the tab is controlled.
        call(&client, "scroll", json!({"x":0,"y":-10000})).await;
        browser.focus_page();
        click_at(&browser, 50).await;
        type_in(&browser, "x").await;
        let typed = call(&client, "evaluate", json!({"expression":"[document.activeElement.id, document.querySelector('#q').value]"})).await;
        assert_eq!(typed, json!(["q", "Adax"]), "the user's keys are to reach an ordinary field");
        click_at(&browser, 170).await;
        type_in(&browser, "typed").await;
        let held = call(&client, "evaluate", json!({"expression":"[document.activeElement.id, document.querySelector('#secret').value.length]"})).await;
        assert_eq!(held, json!(["secret", "HIDDEN_PASSWORD".len()]), "keys reached the password field");
        println!("ok: the user's keys reach a field, but not a password field while the tab is controlled");

        let lines = call(&client, "console_messages", json!({})).await;
        let lines: Vec<&str> = lines.as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(lines.contains(&"log: From the page") && lines.iter().any(|line| line.starts_with("error: Went wrong")), "{lines:?}");
        println!("ok: the console is read: {lines:?}");
        let shot = rpc(&client, "tools/call", json!({"name":"screenshot","arguments":{}})).await;
        assert!(shot["content"][1]["mimeType"] == "image/png" && shot["content"][1]["data"].as_str().is_some_and(|png| png.starts_with("iVBOR")), "{}", shot["content"][0]);
        println!("ok: a screenshot is a PNG");
        call(&client, "wait_for", json!({"network_idle":true})).await;
        println!("ok: the network is seen to be idle");

        let asked = call(&client, "click", json!({"ref":reference(&snapshot, "\"Ask\"")})).await;
        assert_eq!(asked, json!({"message":"Continue?","pending":true}), "the dialog is the agent's to answer");
        refused(&client, "snapshot", json!({}), "A dialog is open").await;
        call(&client, "handle_dialog", json!({"accept":true})).await;
        call(&client, "wait_for", json!({"text":"Confirmed"})).await;
        println!("ok: the agent answered the page's dialog, and no window came for it");

        refused(&client, "navigate", json!({"url":"file:///C:/Windows/win.ini"}), "Only HTTP and HTTPS").await;
        call(&client, "evaluate", json!({"expression":"document.querySelector('a').click(); 1"})).await;
        pause(500).await;
        assert_eq!(call(&client, "evaluate", json!({"expression":"location.href"})).await, format!("{site}/?agent"), "a link took the tab to a file");
        println!("ok: a controlled tab goes to no file, whoever asks");
        call(&client, "navigate", json!({"url":format!("{site}/?second")})).await;
        let back = call(&client, "navigate", json!({"action":"back"})).await;
        assert_eq!(back["url"], format!("{site}/?agent"), "{back}");
        println!("ok: the agent went on to another page and back");

        // A private window: not listed, not to be shared, and never where an agent's tab opens.
        let private = browser.open_window(true);
        private.open("", true);
        go(&private, &format!("{site}/?private")).await;
        let secret = private.current().unwrap();
        assert_eq!(grant(&private, &secret, agent).err().map(|why| why.to_string()).as_deref(), Some(NO_SHARING));
        assert!(!secret.accounts.agent.controlled());
        let listed = call(&client, "list_tabs", json!({})).await;
        assert!(listed["tabs"].as_array().unwrap().len() == 1 && !listed.to_string().contains("private"), "{listed}");
        let tabs = private.all.borrow().len();
        let another = call(&client, "open_tab", json!({})).await["tab"].as_u64().unwrap();
        assert!(private.all.borrow().len() == tabs && browser.current().is_some_and(|tab| tab.accounts.agent.controlled()), "the agent's tab opened in the private window");
        call(&client, "close_tab", json!({"tab":another})).await;
        println!("ok: a private window is not told of, not shared, and gets no tab of an agent");
        private.window().close();

        // The user shares the tab they have, and takes it back.
        browser.show_tab(&own);
        grant(&browser, &own, agent).expect("a tab with a web page can be shared");
        until("the shared tab is loaded anew", || own.view().is_some_and(|view| !view.is_loading() && view.title() == "Directory ?own")).await;
        let listed = call(&client, "list_tabs", json!({})).await;
        assert_eq!(listed["tabs"].as_array().unwrap().len(), 2, "{listed}");
        println!("ok: a tab that the user shares is the agent's too");
        until("the shared tab is in front", || browser.current().is_some_and(|front| Rc::ptr_eq(&front, &own))).await;
        browser.accounts.agent.bar.emit_by_name::<()>("button-clicked", &[]);
        assert!(!own.accounts.agent.controlled() && tab.accounts.agent.controlled());
        until("the bar is gone with Stop", || !browser.accounts.agent.bar.is_revealed()).await;
        let listed = call(&client, "list_tabs", json!({})).await;
        assert_eq!((listed["tabs"].as_array().unwrap().len(), &listed["tabs"][0]["tab"]), (1, &json!(id)), "{listed}");
        println!("ok: Stop took one tab back");

        app.change(|settings| settings.agent_control = false);
        assert!(!tab.accounts.agent.controlled() && app.accounts.agent.clients.borrow().is_empty());
        let result = rpc(&client, "tools/call", json!({"name":"list_tabs","arguments":{}})).await;
        // The adapter puts "Browser disconnected" before what Windows says of the pipe.
        assert!(result["isError"] == true, "{result}");
        until("the pipe is gone", || pipe::connect(data.path(), no_browser).is_err()).await;
        println!("ok: with agents no longer allowed, every tab is taken back and the pipe is gone");
    });
    passed("an_agent_drives_a_tab_through_the_pipe");
}
