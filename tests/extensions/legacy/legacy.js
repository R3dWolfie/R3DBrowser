chrome.storage.local.get({answer:0}, data => {document.documentElement.dataset.legacy = data.answer;});
