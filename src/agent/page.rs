//! The page of a controlled tab as WebKitGTK has it. What the tools do with it is in core/src/agent/page.rs.
use super::*;
use webkit6::{ScriptDialog, ScriptDialogType, SnapshotOptions, SnapshotRegion};

/// A script dialog that waits for the agent.
pub struct Asked(ScriptDialog);

impl shared::Dialog for Asked {
    fn message(&self) -> String {
        self.0.message().unwrap_or_default().into()
    }

    fn answer(&self, accept: bool, text: &str) {
        match self.0.dialog_type() {
            ScriptDialogType::Confirm | ScriptDialogType::BeforeUnloadConfirm => self.0.confirm_set_confirmed(accept),
            ScriptDialogType::Prompt if accept => self.0.prompt_set_text(text),
            _ => {}
        }
        self.0.close();
    }

    fn dismiss(&self) {
        self.0.close()
    }
}

/// One connection's hold on one tab, and the WebContext its pages are made in.
pub struct Control {
    pub context: webkit6::WebContext,
    shared: Rc<shared::Control<Asked>>,
}

impl std::ops::Deref for Control {
    type Target = shared::Control<Asked>;

    fn deref(&self) -> &Self::Target {
        &self.shared
    }
}

impl Control {
    pub fn new(owner: u32, id: u32, context: webkit6::WebContext) -> Self {
        Self { context, shared: Rc::new(shared::Control::new(owner, id)) }
    }

    pub fn shared(&self) -> Rc<shared::Control<Asked>> {
        self.shared.clone()
    }
}

pub fn attach(tab: &Rc<Tab>, view: &WebView) {
    let Some(c) = tab.control.borrow().clone() else { return };
    // Register the world for the lifetime of the document so refs survive separate calls.
    if let Some(manager) = view.user_content_manager() {
        manager.add_script(&UserScript::for_world(
            shared::GUARD,
            UserContentInjectedFrames::AllFrames,
            UserScriptInjectionTime::Start,
            shared::WORLD,
            &[],
            &[],
        ));
    }
    view.connect_script_dialog(clone!(
        #[weak]
        c,
        #[upgrade_or]
        false,
        move |_, d| {
            c.asked(Asked(d.clone()));
            true
        }
    ));
    view.connect_load_changed(clone!(
        #[weak]
        c,
        move |_, event| {
            if event == LoadEvent::Started {
                c.load_started()
            } else {
                c.changed()
            }
        }
    ));
    view.connect_is_loading_notify(clone!(
        #[weak]
        c,
        move |_| c.changed()
    ));
    view.connect_load_failed(clone!(
        #[weak]
        c,
        #[upgrade_or]
        false,
        move |_, _, _, _| {
            c.load_failed();
            false
        }
    ));
    c.attached();
    view.connect_resource_load_started(clone!(
        #[weak]
        c,
        move |_, resource, _| {
            c.resource_started();
            resource.connect_finished(clone!(
                #[weak]
                c,
                move |_| c.resource_finished()
            ));
        }
    ));
}

/// The view of a controlled tab.
pub struct Driven(pub WebView);

impl shared::Page for Driven {
    fn load(&self, uri: &str) {
        self.0.load_uri(uri)
    }

    fn can_go_back(&self) -> bool {
        self.0.can_go_back()
    }

    fn go_back(&self) {
        self.0.go_back()
    }

    fn can_go_forward(&self) -> bool {
        self.0.can_go_forward()
    }

    fn go_forward(&self) {
        self.0.go_forward()
    }

    fn reload(&self) {
        self.0.reload()
    }

    fn is_loading(&self) -> bool {
        self.0.is_loading()
    }

    fn uri(&self) -> String {
        self.0.uri().unwrap_or_default().into()
    }

    async fn console(&self) -> Result<Vec<String>> {
        let request = webkit6::UserMessage::new("r3d.console", None);
        let reply = self.0.send_message_to_page_future(&request).await?;
        Ok(reply.parameters().and_then(|v| v.get::<Vec<String>>()).unwrap_or_default())
    }

    async fn screenshot(&self, full_page: bool) -> Result<glib::Bytes> {
        let region = if full_page { SnapshotRegion::FullDocument } else { SnapshotRegion::Visible };
        let image = self.0.snapshot_future(region, SnapshotOptions::empty()).await?;
        Ok(gio::spawn_blocking(move || image.save_to_png_bytes()).await.unwrap())
    }

    async fn call(&self, world: &str, body: &str, request: String) -> Result<String> {
        let variables = glib::VariantDict::new(None);
        variables.insert("request", request);
        let output = self.0.call_async_javascript_function_future(body, Some(&variables.end()), Some(world), None).await?;
        Ok(output.to_str().into())
    }
}
