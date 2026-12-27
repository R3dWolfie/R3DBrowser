// What tells computers apart, as a page reads it, for the tests of fingerprinting protection on
// Linux and on Windows. `draw` and `hash` are also there for reading a canvas in other ways.
const hash = (text) => { let x = 2166136261; for (let i = 0; i < text.length; i++) x = Math.imul(x ^ text.charCodeAt(i), 16777619); return (x >>> 0).toString(16); };
const draw = () => {
    const canvas = document.createElement("canvas");
    canvas.width = 240; canvas.height = 60;
    const g = canvas.getContext("2d");
    g.font = "16px Arial"; g.fillStyle = "#f60"; g.fillRect(100, 1, 62, 20);
    g.fillStyle = "#069"; g.fillText("Cwm fjordbank glyphs vext quiz", 2, 15);
    const shade = g.createLinearGradient(0, 0, 240, 60); shade.addColorStop(0, "red"); shade.addColorStop(1, "blue");
    g.fillStyle = shade; g.arc(60, 40, 18, 0, 7); g.fill();
    return canvas;
};
const read = async () => {
    const canvas = draw(), out = { canvas: hash(canvas.toDataURL()) };
    out.pixels = hash(canvas.getContext("2d").getImageData(0, 0, 240, 60).data.join());
    out.blob = await new Promise((done) => canvas.toBlob(async (blob) => done(hash(new Uint8Array(await blob.arrayBuffer()).join()))));
    // A few pixels and flat colour are the same everywhere, and stay exact.
    const g = canvas.getContext("2d");
    g.fillStyle = "#123456"; g.fillRect(0, 0, 240, 60);
    out.small = canvas.getContext("2d").getImageData(0, 0, 8, 8).data.join() === Array(64).fill("18,52,86,255").join();
    out.flat = g.getImageData(0, 0, 240, 60).data.join() === Array(240 * 60).fill("18,52,86,255").join();
    const three = document.createElement("canvas");
    three.width = three.height = 64;
    const gl = three.getContext("webgl"), info = gl.getExtension("WEBGL_debug_renderer_info");
    out.card = [gl.getParameter(info.UNMASKED_VENDOR_WEBGL), gl.getParameter(info.UNMASKED_RENDERER_WEBGL)].join();
    const shader = (kind, source) => { const s = gl.createShader(kind); gl.shaderSource(s, source); gl.compileShader(s); return s; };
    const program = gl.createProgram();
    gl.attachShader(program, shader(gl.VERTEX_SHADER, "attribute vec2 p; varying vec2 v; void main() { v = p; gl_Position = vec4(p, 0, 1); }"));
    gl.attachShader(program, shader(gl.FRAGMENT_SHADER, "precision mediump float; varying vec2 v; void main() { gl_FragColor = vec4(sin(v.x * 9.0) * 0.5 + 0.5, cos(v.y * 7.0) * 0.5 + 0.5, v.x * v.y + 0.5, 1); }"));
    gl.linkProgram(program); gl.useProgram(program);
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, 0, 1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0); gl.drawArrays(gl.TRIANGLES, 0, 3);
    const pixels = new Uint8Array(64 * 64 * 4);
    gl.readPixels(0, 0, 64, 64, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
    out.webgl = hash(pixels.join());
    // Not in every WebKit for Windows.
    if (self.OfflineAudioContext) {
        const audio = new OfflineAudioContext(1, 5000, 44100), tone = audio.createOscillator(), squeeze = audio.createDynamicsCompressor();
        tone.type = "triangle"; tone.frequency.value = 10000;
        tone.connect(squeeze); squeeze.connect(audio.destination); tone.start(0);
        const sound = await audio.startRendering(), copy = new Float32Array(5000);
        sound.copyFromChannel(copy, 0);
        out.audio = sound.getChannelData(0).reduce((sum, v) => sum + Math.abs(v), 0);
        out.copied = copy.reduce((sum, v) => sum + Math.abs(v), 0);
    }
    out.cores = navigator.hardwareConcurrency;
    out.screen = [screen.width, screen.height, screen.availWidth, screen.availHeight, screenX, screenY].join();
    out.window = [outerWidth, outerHeight].join();
    out.ratio = devicePixelRatio;
    // The functions look like the engine's own.
    const shape = (object, name) => { const p = Object.getOwnPropertyDescriptor(object, name), f = p.value ?? p.get; return [f.name, f.length, "prototype" in f, String(f).replace(/\s+/g, " "), Object.keys(p)].join(); };
    out.shapes = [shape(HTMLCanvasElement.prototype, "toDataURL"), shape(CanvasRenderingContext2D.prototype, "getImageData"), shape(WebGLRenderingContext.prototype, "readPixels"),
        self.AudioBuffer ? shape(AudioBuffer.prototype, "getChannelData") : "", shape(Screen.prototype, "width"), shape(Navigator.prototype, "hardwareConcurrency"), shape(Function.prototype, "toString")].join(" ");
    // A frame made on the spot has the same functions, not the engine's bare ones.
    const frame = document.createElement("iframe");
    document.body.append(frame);
    out.frame = hash(frame.contentWindow.HTMLCanvasElement.prototype.toDataURL.call(draw()));
    frame.remove();
    return out;
};
if (top !== self) read().then((out) => top.postMessage(out.canvas, "*"));
else addEventListener("message", (e) => (window.framed = e.data));
