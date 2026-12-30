#!/usr/bin/env python3
"""Screenshots and checks of the Atoll tab on the mock (panel-mock.py) in WebKit, at Atoll's size. Runs in Docker:

  apps/deck/macos/dev/panel-shots.sh [out-dir]        (default /tmp/verso-panel-shots)
  panel-shots.py OUT [ru|en|behaviour]…   only these parts (panel-shots.sh runs them side by side)

Prints one line per check (ok / FAIL) and saves <lang>-<state>.png; exit code 1 if a check failed.
What a command stops is the station's question, shown by the app: here the tab only has to send the command.
"""
import json, subprocess, sys, time, urllib.request
from pathlib import Path
from playwright.sync_api import sync_playwright

W, H = 638, 224          # the web content in Atoll: 638 × 224 pt (2026-12-17 screenshot; openNotchWidth 690 with Atoll's margins)
PORT = 8765
OUT = Path(sys.argv[1] if len(sys.argv) > 1 else "/out")
PARTS = sys.argv[2:] or ["ru", "en", "behaviour"]
BASE = f"http://127.0.0.1:{PORT}"
SHOTS = ["first", "idle", "four", "chat-starting", "chat-running", "images-drawing", "others", "queue", "switching",
         "server-mode", "error", "off", "nostats", "partial", "long", "plain", "read-only"]
failed = []


def check(name, cond, info=""):
    print(("ok    " if cond else "FAIL  ") + name + (f" — {info}" if info and not cond else ""), flush=True)
    if not cond:
        failed.append(name)


def report():
    """The last line of a part, and its exit code."""
    print(f"{len(failed)} failed" if failed else "all checks passed", flush=True)
    return 1 if failed else 0


def log(clear=False):
    req = urllib.request.Request(BASE + "/_log", method="POST" if clear else "GET")
    return json.loads(urllib.request.urlopen(req).read())


def open_page(br, state, lang="ru"):
    p = br.new_page(viewport={"width": W, "height": H}, device_scale_factor=2)
    p.set_default_timeout(5000)
    p.goto(f"{BASE}/?state={state}&lang={lang}")
    p.wait_for_timeout(700)
    return p


def overflow(p):
    """Buttons and lines whose text is cut (scrollWidth > clientWidth), visible ones only."""
    return p.evaluate("""() => [...document.querySelectorAll('button, .nm, .el, #st, .k, .s, .v')]
        .filter(e => e.offsetParent && e.scrollWidth > e.clientWidth + 1 && !e.closest('#presets') && e.id !== 'err')
        .map(e => e.id || e.className || e.textContent.trim().slice(0, 20))""")


def outside(p):
    """Elements that stick out of the panel or out of their card."""
    return p.evaluate(f"""() => [...document.querySelectorAll('.card button, .card .row, .card input')]
        .filter(e => e.offsetParent).filter(e => {{ const r = e.getBoundingClientRect(), c = e.closest('.card').getBoundingClientRect();
          return r.bottom > c.bottom + .5 || r.right > c.right + .5 || r.bottom > {H} }})
        .map(e => e.id || e.className)""")


def overlap(p):
    """Neighbours in a card that overlap (one pushed over another)."""
    return p.evaluate("""() => [...document.querySelectorAll('.col, #ask')].filter(c => c.offsetParent).flatMap(c => {
        const k = [...c.children].filter(e => e.offsetParent && e.getBoundingClientRect().height);
        return k.slice(1).filter((e, i) => e.getBoundingClientRect().top < k[i].getBoundingClientRect().bottom - .5).map(e => e.id || e.className) })""")


mock = subprocess.Popen([sys.executable, str(Path(__file__).with_name("panel-mock.py")), "--port", str(PORT)])
time.sleep(1)
try:
    with sync_playwright() as pw:
        br = pw.webkit.launch()
        for lang in [x for x in PARTS if x != "behaviour"]:
            for st in SHOTS:
                p = open_page(br, st, lang)
                p.screenshot(path=str(OUT / f"{lang}-{st}.png"))
                check(f"{lang}/{st}: nothing sticks out", not outside(p), outside(p))
                check(f"{lang}/{st}: nothing overlaps", not overlap(p), overlap(p))
                apart = p.evaluate("""() => { const [k, v] = ['gpk', 'gpv'].map(i => document.getElementById(i));
                    return !v.offsetParent || !k.textContent || v.getBoundingClientRect().left - k.getBoundingClientRect().right >= 4 }""")
                check(f"{lang}/{st}: who holds the GPU is apart from its label", apart)
                if st not in ("long",):
                    check(f"{lang}/{st}: no cut labels", not overflow(p), overflow(p))
                    # SF in Atoll is wider than the container's fonts (2026-12-17: "Занимает видеокарту" fit here, cut  # cyrillic-ok: a ru label
                    # there): the labels must still fit with the letters spaced out
                    p.add_style_tag(content="*{letter-spacing:.06em!important}"); p.wait_for_timeout(50)
                    check(f"{lang}/{st}: no cut labels with a wider font", not overflow(p), overflow(p))
                p.close()

            # drawing with the chat model on: a hint while typing, then the command goes out — the station asks, not the tab
            log(clear=True)
            p = open_page(br, "chat-running", lang)
            p.fill("#q", "test prompt"); p.wait_for_timeout(100)
            check(f"{lang}: typing with the chat model on says it will stop", p.is_visible("#ih") and not overlap(p), overlap(p))
            p.screenshot(path=str(OUT / f"{lang}-typing.png"))
            p.fill("#q", "x" * 2001); p.wait_for_timeout(100)
            check(f"{lang}: a too long prompt says so and is not sent",
                  "2001" in p.inner_text("#ih") and p.is_disabled("#draw") and not overlap(p) and not overflow(p), overlap(p) + overflow(p))
            p.press("#q", "Enter"); p.fill("#q", "test prompt")
            p.press("#q", "Enter"); p.wait_for_timeout(400)
            sent = [(x["a"], x["p"]) for x in log()]
            check(f"{lang}: drawing with the chat model on is sent at once", sent == [("img", "test prompt")] and not p.is_visible("#ask"), sent)

            r = open_page(br, "read-only", lang)
            r.fill("#q", "test prompt"); r.wait_for_timeout(100)
            check(f"{lang}: no right to stop the chat model: the hint says so and fits", r.is_visible("#ih") and not overflow(r), overflow(r))
            r.close()

            # stopping the model by hand is the tab's own question
            log(clear=True)
            p.fill("#q", "test prompt"); p.click("#stopq"); p.wait_for_timeout(150)
            check(f"{lang}: stopping the model asks first", p.is_visible("#ask") and not log())
            check(f"{lang}: the question fits", not outside(p) and not overlap(p) and not overflow(p), overlap(p) + overflow(p))
            p.screenshot(path=str(OUT / f"{lang}-ask-stop.png"))
            check(f"{lang}: the answer button has the focus", p.evaluate("document.activeElement.id") == "yes")
            p.keyboard.press("Escape"); p.wait_for_timeout(100)
            check(f"{lang}: Esc closes the question, the prompt stays",
                  not p.is_visible("#ask") and p.input_value("#q") == "test prompt" and not log())
            p.click("#stopq"); p.wait_for_timeout(100); p.click("#no"); p.wait_for_timeout(100)
            check(f"{lang}: Cancel closes the question", not p.is_visible("#ask") and not log())
            p.click("#stopq"); p.wait_for_timeout(400); p.click("#yes"); p.wait_for_timeout(400)
            sent = [x["a"] for x in log()]
            check(f"{lang}: the answer sends the stop", sent == ["stopChat"] and not p.is_visible("#ask"), sent)
            p.close()

            # the mode and a server-only preset: sent at once too
            log(clear=True)
            p = open_page(br, "idle", lang)
            p.click("#srv"); p.wait_for_timeout(400)
            p.click("#all"); p.wait_for_timeout(150)
            p.screenshot(path=str(OUT / f"{lang}-picker.png"))
            p.click("#presets button[data-k=nova4-batch]"); p.wait_for_timeout(400)
            sent = [(x["a"], x["p"]) for x in log()]
            check(f"{lang}: server mode, then a server-only preset through it",
                  sent == [("server", None), ("serverStartChat", "nova4-batch")] and not p.is_visible("#ask"), sent)
            p.close()

        if "behaviour" not in PARTS:
            br.close()
            sys.exit(report())

        # another station: no modes, no image engine, its own names and question
        log(clear=True)
        p = open_page(br, "plain", "en")
        check("plain station: no mode button, no image engine", not p.is_visible("#srv") and not p.is_visible("#ui") and not p.is_visible("#cps"))
        check("plain station: the station's names",
              [p.inner_text(x) for x in ("#nm", "#ns", "#gpv", "#mn")] == ["Long context", "256k", "Chat model", "Online"],
              [p.inner_text(x) for x in ("#nm", "#ns", "#gpv", "#mn")])
        p.click("#stopq"); p.wait_for_timeout(150)
        check("plain station: its own words in the question",
              [p.inner_text("#askq"), p.inner_text("#askd")] == ["Stop Chat model?", "Answers of the chat model in progress are cut off"],
              [p.inner_text("#askq"), p.inner_text("#askd")])
        p.close()

        # an engine without presets is started by its name
        log(clear=True)
        p = open_page(br, "no-presets", "en")
        check("no presets: the engine's own name", p.inner_text("#nm") == "Solo", p.inner_text("#nm"))
        p.click("#run"); p.wait_for_timeout(400)
        check("no presets: Start names none", [(x["a"], x["p"]) for x in log()] == [("startChat", None)], log())
        p.close()

        # another station in Deck: the preset of the one before is not offered
        log(clear=True)
        p = open_page(br, "idle", "en")
        p.evaluate("""async () => { for (let i = 1; i < 99; i++) clearInterval(i);
            render(await (await fetch(B + '/state?t=other-station.en')).json()) }""")
        p.click("#run"); p.wait_for_timeout(400)
        check("another station: its own preset starts", [(x["a"], x["p"]) for x in log()] == [("startChat", "mini")], log())
        # something runs that is none of the presets: it is not called by the name of one
        p.evaluate("render({...S, chatOn: true, preset: null})")
        check("an unknown preset runs: the engine's name", p.inner_text("#nm") == "Nova", p.inner_text("#nm"))
        p.close()

        # Enter that ends a word of an input method is not the Enter that draws
        log(clear=True)
        p = open_page(br, "idle")
        p.fill("#q", "fox")
        for how in ({"isComposing": True}, {"keyCode": 229}):
            p.evaluate("how => document.getElementById('q').dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', bubbles: true, ...how}))", how)
        p.wait_for_timeout(400)
        check("Enter of an input method does not draw", not log() and p.input_value("#q") == "fox", log())
        p.close()

        # the state changed since the tab last saw it: the app answers 409 and the tab asks with the new state
        log(clear=True)
        p = open_page(br, "changed")
        p.fill("#q", "кот"); p.press("#q", "Enter"); p.wait_for_timeout(600)  # cyrillic-ok: ru prompt
        sent = [x for x in log() if x["a"] == "img"]
        check("409 changed: the command carried expect", len(sent) == 1 and sent[0]["expect"] == "chat=nova4|img=|mode=d", sent)
        check("409 changed: asks with a note", p.is_visible("#ask") and p.is_visible("#askc"))
        check("409 changed: the prompt stays", p.input_value("#q") == "кот")  # cyrillic-ok: ru prompt
        p.screenshot(path=str(OUT / "ru-ask-changed.png"))
        p.click("#yes"); p.wait_for_timeout(600)
        check("409 changed again: sent once more, asks again",
              len([x for x in log() if x["a"] == "img"]) == 2 and p.is_visible("#ask") and p.is_visible("#askc"))
        p.close()

        # a double click sends one command
        log(clear=True)
        p = open_page(br, "idle")
        p.dblclick("#run"); p.wait_for_timeout(400)
        n = len([x for x in log() if x["a"] == "startChat"])
        check("double click on Start sends one command", n == 1, f"{n} sent")
        p.close()

        # the prompt is cleared only after the app took it
        log(clear=True)
        p = open_page(br, "idle")
        p.fill("#q", "маяк"); p.click("#draw"); p.wait_for_timeout(500)  # cyrillic-ok: ru prompt
        check("draw: sent once and the field cleared", p.input_value("#q") == "" and len([x for x in log() if x["a"] == "img"]) == 1)
        p.close()

        # the queue: services locked, the PC mode is not
        p = open_page(br, "queue")
        check("queue: start, draw, the image engine locked; mode and menu are not",
              p.is_disabled("#stopq") and p.is_disabled("#ui") and p.is_enabled("#srv") and p.is_enabled("[data-a=menu]"))
        p.close()

        # the status refresh keeps the focus; Tab order
        p = open_page(br, "idle")
        p.focus("#q"); p.wait_for_timeout(2500)
        check("a status refresh keeps the focus", p.evaluate("document.activeElement.id") == "q")
        p.evaluate("document.activeElement.blur()")
        order = []
        for _ in range(14):
            p.keyboard.press("Tab")
            order.append(p.evaluate("(e => e.id || e.dataset.a || e.textContent.trim())(document.activeElement)"))
        print("      tab order:", " → ".join(order))
        check("Tab reaches the thumbnails", "im0" in order)
        # a thumbnail from the keyboard: Delete asks, the second Delete trashes
        log(clear=True)
        p.focus("#im0"); p.keyboard.press("Delete"); p.wait_for_timeout(100)
        p.screenshot(path=str(OUT / "ru-trash-sure.png"))
        sure = p.evaluate("document.getElementById('im0').classList.contains('sure')")
        p.keyboard.press("Delete"); p.wait_for_timeout(300)
        check("Delete on a thumbnail: asks, then trashes", sure and [x["a"] for x in log()] == ["trash"], log())
        p.close()

        # a new picture moves the strip while the question is open: the one asked about goes, not its neighbour
        log(clear=True)
        p = open_page(br, "idle")
        p.evaluate("() => { for (let i = 1; i < 99; i++) clearInterval(i) }")   # a refresh would put the strip back
        p.focus("#im0"); p.keyboard.press("Delete")
        moved = p.evaluate("""() => { S.images.unshift({key: 'new', prompt: 'new'}); render(S);
            return ['im0', 'im1'].map(i => document.getElementById(i).classList.contains('sure')) }""")
        p.focus("#im0"); p.keyboard.press("Delete"); p.wait_for_timeout(100)
        check("the strip moved: the new picture in the same place is asked about first", moved == [False, True] and not log(), log())
        p.focus("#im1"); p.keyboard.press("Delete"); p.keyboard.press("Delete"); p.wait_for_timeout(300)
        check("the strip moved: the picture is named by its key", [(x["a"], x["p"]) for x in log()] == [("trash", "a1")], log())
        p.close()

        # a device that may not control the station still draws
        log(clear=True)
        p = open_page(br, "read-only")
        check("no right to control: only drawing is open",
              p.is_disabled("#stopq") and p.is_disabled("#srv") and p.is_disabled("#ui") and p.is_enabled("#again"))
        p.fill("#q", "fox"); p.click("#draw"); p.wait_for_timeout(400)
        check("no right to control: the prompt is sent", [(x["a"], x["p"]) for x in log()] == [("img", "fox")], log())
        p.close()

        # the app stopped answering
        p = open_page(br, "dead"); p.wait_for_timeout(4500)
        check("no app: the 'not running' screen", p.is_visible("#dead") and not p.is_visible("#cols"))
        p.screenshot(path=str(OUT / "ru-dead.png"))
        p.close()

        # reduced motion: no animations
        ctx = br.new_context(viewport={"width": W, "height": H}, reduced_motion="reduce")
        p = ctx.new_page(); p.goto(f"{BASE}/?state=chat-starting"); p.wait_for_timeout(500)
        check("reduced motion: no animation", p.evaluate("getComputedStyle(document.getElementById('dot')).animationName") == "none")
        ctx.close()
        br.close()
finally:
    mock.terminate()
sys.exit(report())
