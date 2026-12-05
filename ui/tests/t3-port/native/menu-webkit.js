// Injected alongside FakeEngine at document start by menu-webkit.py.
const engine = new FakeEngine();
engine.access = "confirm";
engine.claude = {
  installed: true, version: "2.1.0", auth: "authenticated",
  models: [{ id: "opus", displayName: "Claude Opus", isDefault: true }],
};
const chatCount = Number(new URLSearchParams(location.search).get("chats"));
for (let index = 1; index < chatCount; index++) {
  engine.seed("other-" + index, { title: "Chat " + index, user: "Question", assistant: "Answer" });
}
engine.seed("active", { title: "Active chat", user: "Question", assistant: "Answer" });
window.__HOH_T3_TEST_ENGINE__ = {
  request: (method, params) => engine.request(method, params),
  subscribe: async listener => engine.subscribe(listener),
  subscribeStatus: async listener => { listener({ state: "ready" }); return () => {}; },
  subscribeQuestions: async () => () => {},
};

window.measureAtelierMenus = async () => {
  const frame = () => new Promise(resolve => requestAnimationFrame(() => resolve(performance.now())));
  const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
  const until = async (condition, name) => {
    const deadline = performance.now() + 10_000;
    while (!condition()) {
      if (performance.now() > deadline) throw Error("Timed out waiting for " + name);
      await frame();
    }
  };
  await until(() => {
    const start = [...document.querySelectorAll("button")].find(button => button.textContent.trim() === "Start");
    start?.click();
    return document.querySelector("[contenteditable=true]")?.clientWidth > 0;
  }, "chat composer");
  await wait(600);
  const results = {};
  for (const [name, triggerSelector, popupRole] of [
    ["chat menu", 'button[aria-label^="Chat actions for"]', "menu"],
    ["model picker", 'button[aria-haspopup=dialog][aria-label*="Opus"]', "dialog"],
  ]) {
    const popup = () => document.querySelector('[role="' + popupRole + '"]');
    await until(() => document.querySelector(triggerSelector), name + " trigger");
    const samples = [];
    for (let attempt = 0; attempt < 6; attempt++) {
      const button = document.querySelector(triggerSelector);
      button.focus();
      await frame();
      const start = performance.now();
      for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) {
        const EventType = type.startsWith("pointer") ? PointerEvent : MouseEvent;
        button.dispatchEvent(new EventType(type, { bubbles: true, cancelable: true, button: 0,
          buttons: type.endsWith("down") ? 1 : 0, pointerType: "mouse" }));
      }
      await until(() => popup()?.getBoundingClientRect().width > 0, name);
      const elapsed = await frame() - start;
      if (attempt > 0) samples.push(elapsed);
      document.activeElement.dispatchEvent(new KeyboardEvent("keydown", {
        key: "Escape", code: "Escape", bubbles: true, cancelable: true,
      }));
      await until(() => !popup(), name + " to close");
      await wait(150);
    }
    results[name] = samples;
  }
  return JSON.stringify(results);
};
