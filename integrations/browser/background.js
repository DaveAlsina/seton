// Answers `seton native-host` with the active tab and its selection. Nothing is
// read from any page until Seton's hotkey asks for it.
const api = globalThis.browser ?? globalThis.chrome;
const HOST = "com.seton.capture";
// Seton gives up after 400 ms; send the bare page before that.
const SELECTION_TIMEOUT_MS = 280;
// Longer links are rejected by Seton, so fall back to the page itself.
const MAX_URL_LENGTH = 8000;

let port = null;

function connect() {
  if (port) return;
  const opened = api.runtime.connectNative(HOST);
  port = opened;
  opened.onMessage.addListener(async ({ id }) => {
    const source = await currentSource().catch(() => null);
    if (port === opened) opened.postMessage({ ...source, id });
  });
  opened.onDisconnect.addListener(() => {
    // Read lastError so a missing host is not reported as an uncaught error.
    void api.runtime.lastError;
    if (port === opened) port = null;
  });
}

async function currentSource() {
  const { id: windowId, focused } = await api.windows.getLastFocused();
  // Another profile of this browser owns the focused window; stay out of its way.
  if (!focused) return null;
  const [tab] = await api.tabs.query({ active: true, windowId });
  if (!tab?.url) return null;
  const selected = await Promise.race([
    selectionIn(tab.id),
    new Promise((resolve) => setTimeout(resolve, SELECTION_TIMEOUT_MS, null)),
  ]);
  return {
    focused,
    title: tab.title?.slice(0, 500) ?? "",
    url: selected?.directive ? withDirective(tab.url, selected.directive) : tab.url,
    quote: selected?.quote,
  };
}

async function selectionIn(tabId) {
  const run = (target) =>
    api.scripting
      .executeScript({
        target: { tabId, ...target },
        files: ["vendor/fragment-generation-utils.js", "capture.js"],
        injectImmediately: true,
      })
      // Browser pages, stores and the PDF viewer do not allow scripts.
      .catch(() => []);

  const [top] = await run({});
  if (top?.result) return top.result;
  // A text fragment cannot point inside an iframe, so keep only the quote.
  const nested = (await run({ allFrames: true })).find((frame) => frame.result);
  return nested ? { quote: nested.result.quote } : null;
}

function withDirective(url, directive) {
  const hashAt = url.indexOf("#");
  const page = hashAt < 0 ? url : url.slice(0, hashAt);
  const [hash] = hashAt < 0 ? [""] : url.slice(hashAt + 1).split(":~:");
  const link = `${page}#${hash}:~:text=${directive}`;
  return link.length <= MAX_URL_LENGTH ? link : url;
}

api.runtime.onStartup.addListener(connect);
api.runtime.onInstalled.addListener(connect);
// Reconnects after Seton is upgraded or its host dies.
api.alarms.create("connect", { periodInMinutes: 1 });
api.alarms.onAlarm.addListener(connect);
connect();
