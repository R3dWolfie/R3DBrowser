browser.storage.local.get("answer").then(o => { document.title = "Answer " + o.answer; });
