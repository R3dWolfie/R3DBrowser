//! Tests of what our own patches give to pages: game controllers (`0063`), whole folders (`0064`), and canvases that
//! are drawn away from the page (`0065`).
//! usage: dot-source env.ps1, then cargo test -- --ignored --nocapture NAME
use crate::browser::Browser;
use crate::clipboard_tests::{FILES, drop_at, files, put};
use crate::page_tests::{ask_page, go, html, passed, serve, start, until, until_page_says};
use crate::webkit::chosen;
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::Cell;
use std::os::windows::ffi::OsStrExt;
use std::rc::Rc;
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW};

/// What a page finds of controllers. Without one it finds the functions and an empty list, which is all this can
/// tell on a computer that has none.
#[test]
#[ignore]
fn pages_find_controllers() {
    let (_data, app, browser) = start();
    let site = serve(|_| html("<!doctype html><title>Pads</title>"));
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "Pads").await;
        let there = "return [typeof navigator.getGamepads, typeof Gamepad, typeof GamepadEvent, typeof GamepadHapticActuator, 'ongamepadconnected' in window].join()";
        assert_eq!(ask_page(&browser, there).await, "function,function,function,function,true");
        // The first question has the browser look for controllers, and none is told of before a button is pressed.
        assert_eq!(ask_page(&browser, "return JSON.stringify([...navigator.getGamepads()])").await, "[]");
        crate::page_tests::pause(1500).await;
        assert_eq!(ask_page(&browser, "return String([...navigator.getGamepads()].filter(pad => pad).length)").await, "0");
        app.quit();
    });
    passed("pages_find_controllers");
}

/// For somebody with an Xbox controller in their hand: plug it in, start this, press A, and pull it out again when
/// asked to. Not among the tests that run by themselves.
#[test]
#[ignore]
fn a_controller_in_your_hand() {
    let (_data, app, browser) = start();
    let site = serve(|_| {
        html(
            "<!doctype html><title>Pad</title><h1>Press A, then follow the terminal.</h1><script>
window.seen = [];
ongamepadconnected = event => seen.push('connected ' + event.gamepad.index + ' ' + event.gamepad.mapping + ' ' + event.gamepad.buttons.length + ' ' + event.gamepad.axes.length + ' ' + event.gamepad.id);
ongamepaddisconnected = event => seen.push('disconnected ' + event.gamepad.index);
function pad() { return [...navigator.getGamepads()].find(pad => pad); }
pad();
</script>",
        )
    });
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "Pad").await;
        browser.focus_page();
        until_page_says(&browser, "return seen[0]", "connected 0 standard 17 4 Xbox 360 Controller (XInput STANDARD GAMEPAD)").await;
        println!("ok: the controller is there. Hold the left trigger half down.");
        until_page_says(&browser, "const value = pad()?.buttons[6].value; return String(value > 0.2 && value < 0.8)", "true").await;
        println!("ok: a trigger is more than on and off. Push the left stick up, all the way.");
        until_page_says(&browser, "return String(pad()?.axes[1] < -0.9)", "true").await;
        println!("ok: up is less than nothing. It shakes now, for a second.");
        assert_eq!(ask_page(&browser, "return await pad().vibrationActuator.playEffect('dual-rumble', { duration: 1000, strongMagnitude: 1, weakMagnitude: 1 })").await, "complete");
        println!("ok: it has shaken. Pull it out, or switch it off.");
        until_page_says(&browser, "return seen.at(-1)", "disconnected 0").await;
        app.quit();
    });
    passed("a_controller_in_your_hand");
}

/// A folder goes to a page as it is: chosen for a field, dropped on one, and dropped on the page, which walks through
/// it. The page's process sees no files, so all of it comes from another one.
#[test]
#[ignore]
fn a_whole_folder_goes_to_a_page() {
    let (data, app, browser) = start();
    let folder = data.path().join("album");
    std::fs::create_dir_all(folder.join("inner").join("deep")).unwrap();
    std::fs::write(folder.join("one.txt"), "1").unwrap();
    std::fs::write(folder.join("inner").join("two.txt"), "2").unwrap();
    std::fs::write(folder.join("inner").join("deep").join("three.txt"), "3").unwrap();
    std::fs::write(folder.join("desktop.ini"), "hidden").unwrap();
    let hidden: Vec<u16> = folder.join("desktop.ini").as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a path that ends with a zero.
    assert!(unsafe { SetFileAttributesW(hidden.as_ptr(), FILE_ATTRIBUTE_HIDDEN) } != 0);
    let site = serve(|_| {
        html(
            r#"<!doctype html><title>Folders</title><style>* { position: absolute; left: 0; width: 300px; height: 100px }</style>
<div id=zone></div><input id=field type=file webkitdirectory style="top: 150px">
<script>
window.got = { field: '', zone: '' };
const sorted = list => JSON.stringify(list.sort((a, b) => a[0] < b[0] ? -1 : 1));
field.onchange = async () => got.field = sorted(await Promise.all([...field.files].map(async file => [file.webkitRelativePath, await file.text()])));
zone.ondragenter = zone.ondragover = event => event.preventDefault();
const walk = async entry => {
    if (entry.isFile) return [[entry.fullPath, await (await new Promise((done, failed) => entry.file(done, failed))).text()]];
    const inside = await new Promise((done, failed) => entry.createReader().readEntries(done, failed));
    return (await Promise.all(inside.map(walk))).flat();
};
zone.ondrop = event => {
    event.preventDefault();
    const entry = event.dataTransfer.items[0].webkitGetAsEntry();
    walk(entry).then(all => got.zone = (entry.isDirectory ? 'folder ' : 'file ') + sorted(all), why => got.zone = 'failed: ' + why);
};
</script>"#,
        )
    });
    let all = |before: &str| format!(r#"[["{before}album/inner/deep/three.txt","3"],["{before}album/inner/two.txt","2"],["{before}album/one.txt","1"]]"#);
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "Folders").await;
        let view = browser.current().unwrap().view().unwrap();
        view.choose_by("document.querySelector('#field').click()", &gio::File::for_path(&folder).uri());
        until_page_says(&browser, "return got.field", &all("")).await;
        assert!(chosen::asked_for_folders(), "the page asks for a folder, not for files");
        println!("ok: a folder is chosen");

        let page = view.window();
        ask_page(&browser, "field.value = ''; got.field = ''; return ''").await;
        put(page, &[(FILES, files(&[&folder]))]);
        assert_eq!(drop_at(&browser, 50, 200).await, 1);
        until_page_says(&browser, "return got.field", &all("")).await;
        println!("ok: a folder is dropped on a field for folders");

        assert_eq!(drop_at(&browser, 50, 50).await, 1);
        until_page_says(&browser, "return got.zone", &format!("folder {}", all("/"))).await;
        println!("ok: a page walks through a folder that was dropped on it");
        app.quit();
    });
    passed("a_whole_folder_goes_to_a_page");
}

const WORKER: &str = r#"
onmessage = async event => {
    const said = {};
    const own = new OffscreenCanvas(16, 16), kinds = kind => !!new OffscreenCanvas(8, 8).getContext(kind);
    said.kinds = [kinds('2d'), kinds('bitmaprenderer'), kinds('webgl')].join();
    const pen = own.getContext('2d');
    pen.fillStyle = 'rgb(10, 20, 30)';
    pen.fillRect(0, 0, 16, 16);
    said.pixel = pen.getImageData(3, 3, 1, 1).data.join();
    pen.font = '20px sans-serif';
    said.writes = pen.measureText('hello').width > 10;
    const blob = await own.convertToBlob();
    said.blob = blob.type + (blob.size > 50);
    const bitmap = own.transferToImageBitmap();
    said.bitmap = [bitmap.width, bitmap.height].join();
    // Sixty pictures for the page, each in a colour of its own, as fast as they can be drawn.
    const shown = event.data.getContext('2d');
    let round = 0;
    const draw = () => {
        shown.fillStyle = `rgb(0, ${++round}, 200)`;
        shown.fillRect(0, 0, 300, 150);
        if (round < 60) return requestAnimationFrame(draw);
        said.rounds = round;
        postMessage([said, bitmap], [bitmap]);
    };
    draw();
};"#;

/// A canvas is drawn by a worker while the page itself does something else, and the last picture is the one that stays.
/// `webgl` is not to be had in a worker, as in WebKitGTK, but on the page it is where the computer has it at all.
#[test]
#[ignore]
fn a_worker_draws_a_canvas() {
    let (_data, app, browser) = start();
    let site = serve(|path| match path {
        "/worker.js" => Some(("text/javascript", WORKER.as_bytes().to_vec())),
        _ => html(
            r#"<!doctype html><title>Canvas</title><body style="margin: 0"><canvas id=shown width=300 height=150></canvas><script>
window.said = '';
const canvas = document.querySelector('#shown'), away = canvas.transferControlToOffscreen(), worker = new Worker('/worker.js');
worker.onerror = event => said = 'failed: ' + event.message;
worker.onmessage = event => {
    const copy = document.createElement('canvas').getContext('2d');
    copy.drawImage(event.data[1], 0, 0);
    said = JSON.stringify({ ...event.data[0], sent: copy.getImageData(3, 3, 1, 1).data.join() });
};
worker.postMessage(away, [away]);
function colour() {
    const copy = document.createElement('canvas').getContext('2d');
    copy.drawImage(canvas, 0, 0);
    return copy.getImageData(5, 5, 1, 1).data.join();
}
function busy() { const until = performance.now() + 700; while (performance.now() < until); return 'was busy'; }
window.kinds = ['2d', 'bitmaprenderer', 'webgl'].map(kind => !!new OffscreenCanvas(8, 8).getContext(kind)).join();
window.here = !!document.createElement('canvas').getContext('webgl');
</script>"#,
        ),
    });
    glib::MainContext::default().block_on(async {
        // A dark page has its colours turned twice where there are pictures, which strong ones do not survive unchanged.
        browser.change(|settings| settings.dark_pages = r3dbrowser_core::settings::DarkPages::Off);
        go(&browser, &site, "Canvas").await;
        assert_eq!(ask_page(&browser, "return busy()").await, "was busy");
        let worker = r#"{"kinds":"true,true,false","pixel":"10,20,30,255","writes":true,"blob":"image/pngtrue","bitmap":"16,16","rounds":60,"sent":"10,20,30,255"}"#;
        until_page_says(&browser, "return said", worker).await;
        println!("ok: a worker draws, writes and sends pictures");
        until_page_says(&browser, "return colour()", "0,60,200,255").await;
        println!("ok: the canvas holds the last picture the worker drew");

        // And so does what is seen of it.
        for tries in 0.. {
            let seen = seen(&browser, 20, 20).await;
            println!("the page shows {seen:?}");
            if seen == [0, 60, 200] {
                break;
            }
            assert!(tries < 20, "the last picture is not shown");
            crate::page_tests::pause(200).await;
        }

        let (kinds, here) = (ask_page(&browser, "return kinds").await, ask_page(&browser, "return String(here)").await);
        assert_eq!(kinds, format!("true,true,{here}"), "the page itself draws in canvases that are nowhere");
        app.quit();
    });
    passed("a_worker_draws_a_canvas");
}

/// The colour the page shows at a place.
async fn seen(browser: &Browser, x: usize, y: usize) -> [u8; 3] {
    let found: Rc<Cell<Option<[u8; 3]>>> = Rc::default();
    let here = found.clone();
    browser.current().unwrap().view().unwrap().picture(move |picture| {
        let picture = picture.expect("a picture of the page");
        let at = y * picture.row + x * 4;
        here.set(Some([picture.pixels[at + 2], picture.pixels[at + 1], picture.pixels[at]]));
    });
    until("there is a picture of the page", || found.get().is_some()).await;
    found.get().unwrap()
}

/// WebKit's timers in the browser's own process, under GTK's loop (`0062`): the one for a page that is to close and
/// does not answer.
#[test]
#[ignore]
fn a_page_that_hangs_can_be_closed() {
    let (_data, app, browser) = start();
    let site = serve(|_| html("<!doctype html><title>Hangs</title><script>addEventListener('beforeunload', () => {})</script>"));
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "Hangs").await;
        browser.open("", true);
        until("there are two tabs", || browser.tabs.n_pages() == 2).await;
        go(&browser, &format!("{site}/second"), "Hangs").await;
        until_page_says(&browser, "return location.pathname", "/second").await;
        let view = browser.current().and_then(|tab| tab.view()).unwrap();
        view.call("const end = performance.now() + 8000; while (performance.now() < end); return ''", &[], |_| {});
        crate::page_tests::pause(700).await;
        let asked = std::time::Instant::now();
        assert!(!view.try_close(), "it is asked, as it has something to say before it goes");
        until("the page is closed", || browser.tabs.n_pages() == 1).await;
        println!("ok: closed after {:?}", asked.elapsed());
        assert!(asked.elapsed() < std::time::Duration::from_secs(4), "only once the page went on");
        app.quit();
    });
    passed("a_page_that_hangs_can_be_closed");
}

/// Things that move, fade, turn, scroll, are clipped, masked, coloured and painted again, each step another one, by
/// numbers that are the same every time. Now and then some of what the engine cannot tell the reach of.
const MOVING: &str = "<!doctype html><title>Moving</title><style>
    body { margin: 0; background: #234; color: #fff; font: 16px sans-serif; overflow: hidden }
    .box { position: absolute; width: 90px; height: 60px; will-change: transform; background: #c33 }
    .round { position: absolute; left: 40px; top: 40px; width: 200px; height: 140px; overflow: hidden; border-radius: 40px; will-change: transform; background: #474 }
    .scroll { position: absolute; left: 300px; top: 60px; width: 180px; height: 160px; overflow: auto; background: #666 }
    .masked { position: absolute; left: 60px; top: 260px; width: 160px; height: 90px; background: #cc3; will-change: transform; -webkit-mask-image: linear-gradient(#000, transparent) }
    .coloured { position: absolute; left: 260px; top: 260px; width: 160px; height: 90px; background: #3ac; will-change: transform; filter: invert(1) hue-rotate(90deg) }
    </style><body><div class=round><div class=box style='background:#fa0'></div></div><div class=scroll><div style='height:900px;background:linear-gradient(red,blue)'>long</div></div>
    <div class=masked><div class=box></div></div><div class=coloured><div class=box></div></div><p id=text style='position:absolute;left:20px;bottom:10px'>0</p><canvas id=pen width=80 height=80 style='position:absolute;right:20px;top:20px'></canvas>
    <script>
    let seed = 7, step = 0;
    const roll = (n) => (seed = (seed * 48271) % 2147483647) % n, pick = (list) => list[roll(list.length)], all = (what) => [...document.querySelectorAll(what)];
    for (let i = 0; i < 12; i++) document.body.append(Object.assign(document.createElement('div'), { className: 'box', style: `left:${roll(500)}px;top:${roll(320)}px;background:hsl(${roll(360)} 70% 50%)` }));
    const steps = [
        () => pick(all('.box')).style.transform = `translate(${roll(80) - 40}px, ${roll(80) - 40}px) rotate(${roll(360)}deg)`,
        () => pick(all('.box')).style.opacity = roll(10) / 10,
        () => pick(all('.box')).style.background = `hsl(${roll(360)} 70% 50%)`,
        () => pick(all('.round, .masked, .coloured')).style.transform = `translate(${roll(60)}px, ${roll(60)}px) scale(${0.5 + roll(10) / 10})`,
        () => pick(all('.masked, .coloured, .round')).style.opacity = 0.3 + roll(7) / 10,
        () => document.querySelector('.scroll').scrollTop = roll(700),
        () => text.textContent = step,
        () => { const draw = pen.getContext('2d'); draw.fillStyle = `hsl(${roll(360)} 90% 60%)`; draw.fillRect(roll(60), roll(60), 20, 20); },
        () => { const box = pick(all('body > .box')); box.remove(); document.body.append(box); },
        () => pick(all('.box')).style.zIndex = roll(5),
        () => pick(all('.box')).style.visibility = pick(['hidden', 'visible']),
        () => pick(all('.round')).style.borderRadius = `${roll(60)}px`,
        () => pick(all('.box')).style.width = `${30 + roll(120)}px`,
        () => {},
    ];
    const reaching = [['filter', 'blur(3px)', ''], ['transform', 'perspective(300px) rotateY(40deg)', ''], ['backdropFilter', 'blur(4px)', '']];
    const next = () => {
        for (let i = roll(3); i >= 0; i--) pick(steps)();
        if (step % 50 === 30) { const [name, value] = pick(reaching), box = pick(all('body > .box')); box.style[name] = value; setTimeout(() => box.style[name] = '', 100); }
        if (++step < 300) requestAnimationFrame(next); else document.title = 'Still';
    };
    onclick = () => requestAnimationFrame(next);
    </script>";

/// What the page looks like after each step when only what changed was drawn, against all of it drawn anew: the engine
/// compares them itself (`0072`).
#[test]
#[ignore]
fn pictures_drawn_in_part_are_whole() {
    let folder = tempfile::tempdir().unwrap();
    let notes = folder.path().join("pictures.txt");
    // SAFETY: nothing else runs yet that could read it. The engine's processes get it from this one.
    unsafe { std::env::set_var("R3D_CHECK_PICTURES", &notes) };
    let (_data, app, browser) = start();
    let site = serve(|_| html(MOVING));
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "Moving").await;
        ask_page(&browser, "onclick(); return ''").await;
        until("the page has made its steps", || crate::page_tests::title(&browser) == "Still").await;
        app.quit();
    });
    let notes = std::fs::read_to_string(&notes).expect("the engine compares pictures");
    let (same, wrong): (Vec<&str>, Vec<&str>) = notes.lines().partition(|line| line.starts_with("same: "));
    let nothing = same.iter().filter(|line| line.contains(" 0x0 of ")).count();
    println!("{} pictures drawn in part, {nothing} of them not at all, {} wrong", notes.lines().count(), wrong.len());
    wrong.iter().take(10).for_each(|line| println!("{line}"));
    assert!(wrong.is_empty());
    assert!(same.len() > 100 && nothing > 0, "most pictures are drawn in part");
    passed("pictures_drawn_in_part_are_whole");
}
