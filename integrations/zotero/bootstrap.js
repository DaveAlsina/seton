/* global Zotero, Services */
// Gives Seton two things:
//  1. GET /seton/context on Zotero's local server: what is being read, and the
//     passage selected or highlighted in it.
//  2. A `seton` parameter on zotero://open-pdf links, so text that was selected
//     but never saved as an annotation can still be reopened in place.

const ENDPOINT = "/seton/context";
/** How long a highlight made in the open document still counts as current. */
const RECENT_MS = 2 * 60 * 1000;
const MAX_POSITION_CHARS = 2500;

let restoreProtocol = null;

function install() {}
function uninstall() {}

function startup() {
  Zotero.Server.Endpoints[ENDPOINT] = class {
    supportedMethods = ["GET"];
    async init(_request) {
      try {
        const source = await currentSource();
        return source ? [200, "application/json", JSON.stringify(source)] : 204;
      } catch (error) {
        Zotero.logError(error);
        return 500;
      }
    }
  };
  restoreProtocol = extendOpenLinks();
}

function shutdown() {
  delete Zotero.Server.Endpoints[ENDPOINT];
  restoreProtocol?.();
  restoreProtocol = null;
}

async function currentSource() {
  const main = Zotero.getMainWindow();
  const active = Services.focus.activeWindow ?? main;
  const reader =
    active === main
      ? Zotero.Reader.getByTabID(main?.Zotero_Tabs.selectedID)
      : Zotero.Reader._readers.find((r) => r._window === active);
  if (reader) return readerSource(reader);

  const [item] = main?.ZoteroPane?.getSelectedItems() ?? [];
  return item ? { ...describe(item), url: link("select", item) } : null;
}

async function readerSource(reader) {
  const attachment = await Zotero.Items.getAsync(reader.itemID);
  const found = selectedText(reader) ?? (await currentAnnotation(reader, attachment));
  const source = { ...describe(attachment, found?.pageLabel), quote: found?.quote };

  const params = new URLSearchParams();
  const page = found?.position?.pageIndex;
  if (Number.isInteger(page)) params.set("page", page + 1);
  if (found?.key) {
    params.set("annotation", found.key);
  } else if (found?.position) {
    const position = compactPosition(found.position);
    if (position) params.set("seton", position);
  }
  // URLSearchParams writes spaces as "+", which Zotero would keep literally.
  const query = params.toString().replaceAll("+", "%20");
  return { ...source, url: link("open-pdf", attachment) + (query && `?${query}`) };
}

/** Text selected right now; the reader keeps it as a not-yet-saved annotation. */
function selectedText(reader) {
  const state = reader._internalReader?._state;
  const popup = state?.primaryViewSelectionPopup ?? state?.secondaryViewSelectionPopup;
  if (!popup?.annotation?.text) return null;
  // Copy out of the reader's content compartment.
  const { text, position, pageLabel } = JSON.parse(JSON.stringify(popup.annotation));
  return { quote: text, position, pageLabel };
}

/** The annotation that is selected, or else the one just made. */
async function currentAnnotation(reader, attachment) {
  const [key] = Array.from(reader._internalReader?._state?.selectedAnnotationIDs ?? []);
  let item = key && (await Zotero.Items.getByLibraryAndKeyAsync(attachment.libraryID, key));
  if (!item) {
    const added = (a) => Zotero.Date.sqlToDate(a.dateAdded, true).getTime();
    item = attachment
      .getAnnotations()
      .filter((a) => Date.now() - added(a) < RECENT_MS)
      .sort((a, b) => added(b) - added(a))[0];
  }
  if (!item) return null;
  return {
    key: item.key,
    quote: item.annotationText || item.annotationComment || undefined,
    position: parsePosition(item.annotationPosition),
    pageLabel: item.annotationPageLabel,
  };
}

/** Title plus a citation-like locator: "Vaswani et al. 2017, p. 14". */
function describe(item, pageLabel) {
  const work = item.topLevelItem ?? item;
  const byline = [work.firstCreator, work.isRegularItem() && work.getField("year")]
    .filter(Boolean)
    .join(" ");
  const detail = [byline, pageLabel && `p. ${pageLabel}`].filter(Boolean).join(", ");
  return { title: work.getDisplayTitle(), detail: detail || undefined };
}

function link(action, item) {
  const library = Zotero.Libraries.get(item.libraryID);
  const path = library.libraryType === "group" ? `groups/${library.groupID}` : "library";
  return `zotero://${action}/${path}/items/${item.key}`;
}

/** Serializes a reader position, dropping precision and tail lines to fit a URL. */
function compactPosition(position) {
  const round = (_key, value) =>
    typeof value === "number" ? Math.round(value * 10) / 10 : value;
  let json = JSON.stringify(position, round);
  if (json.length > MAX_POSITION_CHARS && position.rects) {
    const { pageIndex, rects } = position;
    json = JSON.stringify({ pageIndex, rects: rects.slice(0, 12) }, round);
  }
  return json.length <= MAX_POSITION_CHARS ? json : null;
}

/** Teaches zotero://open-pdf the `seton` parameter; returns the undo function. */
function extendOpenLinks() {
  const handler = Services.io.getProtocolHandler("zotero").wrappedJSObject;
  const extension = handler?._extensions?.["zotero://open-pdf"];
  if (!extension) {
    Zotero.debug("Seton: cannot extend zotero://open-pdf; links will open at the page");
    return null;
  }
  const original = extension.doAction;
  extension.doAction = async function (uri) {
    try {
      if (await openAtPosition(uri.spec)) return undefined;
    } catch (error) {
      Zotero.logError(error);
    }
    return original.call(this, uri);
  };
  return () => {
    extension.doAction = original;
  };
}

async function openAtPosition(spec) {
  const match = spec.match(/^zotero:\/\/open-pdf\/(?:library|groups\/(\d+))\/items\/(\w+)\?(.*)$/);
  const position = match && parsePosition(new URLSearchParams(match[3]).get("seton"));
  if (!position) return false;
  const libraryID = match[1]
    ? Zotero.Groups.getLibraryIDFromGroupID(Number(match[1]))
    : Zotero.Libraries.userLibraryID;
  const item = await Zotero.Items.getByLibraryAndKeyAsync(libraryID, match[2]);
  if (!item?.isFileAttachment()) return false;
  await Zotero.FileHandlers.open(item, {
    location: { position },
    openInWindow: Zotero.Prefs.get("openReaderInNewWindow"),
    fromLink: true,
  });
  return true;
}

/**
 * Links can come from any web page, so rebuild the position from the few fields
 * the reader needs instead of passing parsed JSON through.
 */
function parsePosition(json) {
  let raw;
  try {
    raw = JSON.parse(json);
  } catch {
    return null;
  }
  if (!raw || typeof raw !== "object") return null;

  if (Number.isInteger(raw.pageIndex) && raw.pageIndex >= 0) {
    const rects = cleanRects(raw.rects);
    if (!rects?.length) return null;
    const next = cleanRects(raw.nextPageRects);
    return { pageIndex: raw.pageIndex, rects, ...(next?.length && { nextPageRects: next }) };
  }
  return cleanSelector(raw);
}

function cleanRects(rects) {
  const isRect = (r) => Array.isArray(r) && r.length === 4 && r.every(Number.isFinite);
  return Array.isArray(rects) && rects.length <= 500 && rects.every(isRect) ? rects : null;
}

/** EPUB and snapshot positions: W3C annotation selectors, one refinement deep. */
function cleanSelector({ type, value, conformsTo, start, end, refinedBy }, depth = 0) {
  if (type === "TextPositionSelector") {
    return Number.isInteger(start) && Number.isInteger(end) ? { type, start, end } : null;
  }
  if (!["FragmentSelector", "CssSelector"].includes(type) || typeof value !== "string") return null;
  const selector = { type, value };
  if (typeof conformsTo === "string") selector.conformsTo = conformsTo;
  if (refinedBy && depth === 0) {
    const refined = cleanSelector(refinedBy, 1);
    if (refined) selector.refinedBy = refined;
  }
  return selector;
}
