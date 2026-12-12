// Exercise the actual QML handler with in-memory process doubles.
const fs = require("node:fs");
const assert = require("node:assert/strict");
const qml = fs.readFileSync(require("node:path").join(__dirname, "../templates/yasb/widgets/KomoStack/KomoStack.qml"), "utf8");
assert.doesNotMatch(qml, /["']state["']|query\.run/);
const handler = qml.slice(qml.indexOf("function refresh()"), qml.indexOf("function activate("));
const invoked = [];
function fake() {
    return {running: false, run() { invoked.push(this.command); }};
}
const stack = {workspace: {index: 2, focused: true, floatCount: 0}, coverWorkspaceKey: "0:2"};
const refresh = new Function("stack", "workspaces", "desktopAction", "minimizeCovered", "recoverFocus",
    "coverTarget", "foreground", "needsFocusCheck", handler + "refresh()");
const trigger = (target, active, recover = false) =>
    refresh(stack, {monitorIndex: 0}, "helper", fake(), fake(), target, active, recover);
for (let i = 1; i <= 100; ++i) trigger(i, i);
assert.equal(invoked.length, 0);
stack.workspace.floatCount = 1;
trigger(15, 16);
stack.workspace.focused = false;
trigger(15, 15);
stack.workspace.focused = true;
trigger(15, 15);
Object.assign(stack.workspace, {floatCount: 0, tiledHwnd: 12});
trigger(0, 0, true);
stack.workspace.maximized = true;
trigger(0, 0, true);
assert.deepEqual(invoked, [["helper","minimize-covered","15","0","2"], ["helper","recover-focus","12"]]);
console.log("100 ordinary focus changes, zero CLI calls. Guarded minimize and recovery passed.");
