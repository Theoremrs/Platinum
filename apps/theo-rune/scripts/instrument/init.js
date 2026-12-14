// Live authored functional instrument running natively inside Rune's
// `rune-psychoscript` sandboxed VM (`@rune/ui` + `@platinum/host`), absent from any compiled Rust enum.
const ui = require("@rune/ui");
const host = require("@platinum/host");

const state = {
  claim: "Ladybird SharedImageBuffer vs GPUI Surface",
  weightPct: 75,
  saves: 0,
  findings: 0,
  pendingRequestId: null,
  pendingKind: null,
  lastReceipt: null,
  lastStatus: "Ready (awaiting session action)",
  note: "Zero-copy Mach IOSurface verified with 256px resize slack uv_scale.",
};

function tierFor(pct) {
  if (pct >= 85) return "high";
  if (pct >= 50) return "medium";
  return "low";
}

function submitHostOperation(kind, opName, summary) {
  const res = host.requestOperation(opName, summary, state.note);
  if (!res || !res.accepted) {
    const code = res && res.code ? res.code : "host_refused";
    state.lastStatus = `Refused (${code})`;
    return;
  }
  state.pendingRequestId = res.request_id;
  state.pendingKind = kind;
  state.lastStatus = `Pending ${res.request_id} -> ${res.resource_ref}`;
}

function applyHostReceipt(receipt) {
  if (!receipt || typeof receipt !== "object") return;
  if (state.lastReceipt && state.lastReceipt.request_id === receipt.request_id) {
    return;
  }
  state.lastReceipt = receipt;
  if (receipt.outcome === "applied") {
    if (state.pendingKind === "finding") {
      state.findings += 1;
    } else {
      state.saves += 1;
    }
    state.lastStatus = `Confirmed: ${receipt.summary}`;
  } else {
    state.lastStatus = `Receipt (${receipt.outcome}): ${receipt.summary}`;
  }
  state.pendingRequestId = null;
  state.pendingKind = null;
}

if (host && host.onReceipt && typeof host.onReceipt.Connect === "function") {
  host.onReceipt.Connect((receipt) => {
    applyHostReceipt(receipt);
  });
}

function actionBtn(key, label, fill, onPress) {
  return ui.row(
    {
      key,
      px: 10,
      py: 6,
      radius: 6,
      fill,
      hover: "hover",
      press: "press",
      pressScale: 0.97,
      onPress,
    },
    [ui.text(label, { size: 12, weight: "medium" })],
  );
}

function render() {
  const tier = tierFor(state.weightPct);
  return ui.col(
    {
      key: "instrument-root",
      w: "full",
      pad: 14,
      gap: 10,
      radius: 12,
      fill: ui.hex("#191d26"),
      border: "card-border",
      borderWidth: 1,
    },
    [
      ui.row({ w: "full", align: "center" }, [
        ui.text("Dependency Evidence Compare", { size: 13.5, weight: "semibold" }),
        ui.spacer(),
        ui.text(`confidence: ${state.weightPct}% (${tier})`, {
          size: 11,
          color: "text-secondary",
        }),
      ]),
      ui.text(state.claim, { size: 12, weight: "medium", color: "text-secondary" }),
      ui.text(state.note, { size: 11.5, wrap: true }),
      ui.text(state.lastStatus, { size: 10.5, color: "text-secondary" }),
      ui.row({ w: "full", gap: 8, align: "center" }, [
        actionBtn("boost-weight", "Raise +15%", "control-off", () => {
          state.weightPct = Math.min(100, state.weightPct + 15);
        }),
        actionBtn("save-object", `Save (${state.saves})`, "control-off", () => {
          submitHostOperation("save", "update_bound_object", "Update bound Theorem object");
        }),
        actionBtn("add-finding", `Findings (${state.findings})`, "control-off", () => {
          submitHostOperation("finding", "post_xanadu_finding", "Publish Xanadu finding");
        }),
      ]),
    ],
  );
}

function saveHotState() {
  return {
    claim: state.claim,
    weightPct: state.weightPct,
    saves: state.saves,
    findings: state.findings,
    lastReceipt: state.lastReceipt,
    lastStatus: state.lastStatus,
    note: state.note,
  };
}

function loadHotState(saved) {
  if (!saved || typeof saved !== "object") return;
  if (typeof saved.claim === "string") state.claim = saved.claim;
  if (typeof saved.weightPct === "number") state.weightPct = saved.weightPct;
  if (typeof saved.saves === "number") state.saves = saved.saves;
  if (typeof saved.findings === "number") state.findings = saved.findings;
  if (saved.lastReceipt && typeof saved.lastReceipt === "object") {
    state.lastReceipt = saved.lastReceipt;
  }
  if (typeof saved.lastStatus === "string") state.lastStatus = saved.lastStatus;
  if (typeof saved.note === "string") state.note = saved.note;
}

function snapshotState() {
  return {
    claim: state.claim,
    weightPct: state.weightPct,
    tier: tierFor(state.weightPct),
    saves: state.saves,
    findings: state.findings,
    pendingRequestId: state.pendingRequestId,
    lastReceipt: state.lastReceipt,
    lastStatus: state.lastStatus,
  };
}

module.exports = {
  render,
  saveHotState,
  loadHotState,
  snapshotState,
  onHostReceipt: applyHostReceipt,
};
