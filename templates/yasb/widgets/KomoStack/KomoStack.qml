pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import Yasb
import Yasb.Bar
import "../../shared"

Item {
    id: stack
    required property BarBase bar
    property int count: 0
    property int selected: -1
    property int foreground: focus.window.hwnd ?? 0
    property var workspace: workspaces.workspaces.find(item => item.active)
    property bool coverTracking: false
    property int coverTarget: 0
    readonly property string coverWorkspaceKey: workspaces.connected && !workspaces.paused
        && workspace?.tile === true && workspaces.monitorIndex >= 0
        ? workspaces.monitorIndex + ":" + workspace.index : ""
    readonly property bool needsFocusCheck: workspace?.tile === true
        && workspace.layer === "Floating" && workspace.windowCount > 0
    implicitWidth: count > 1 ? buttons.implicitWidth + 4 : 0
    implicitHeight: 26
    visible: count > 1

    function refresh() {
        if ((workspace?.windowCount > 1 || needsFocusCheck || coverTarget)
            && workspaces.monitorIndex >= 0 && !query.running) {
            query.monitorIndex = workspaces.monitorIndex
            query.workspaceIndex = workspace.index
            query.coverCandidate = coverTarget
            query.run()
        } else if (!(workspace?.windowCount > 1)) {
            count = 0
            selected = -1
        }
    }

    function activate(index) {
        if (index >= 0 && index < count && !action.running) {
            action.command = [stack.cli, "focus-stack-window", String(index)]
            action.run()
        }
    }

    function cancelCoverCheck() {
        coverTarget = 0
    }

    onCoverWorkspaceKeyChanged: cancelCoverCheck()
    onForegroundChanged: {
        cancelCoverCheck()
        if (coverTracking && coverWorkspaceKey !== "")
            coverTarget = foreground
        settle.restart()
    }
    onWorkspaceChanged: settle.restart()
    onNeedsFocusCheckChanged: if (needsFocusCheck) settle.restart()
    Component.onCompleted: {
        coverTracking = true
        settle.start()
    }
    readonly property string cli: "@@BIN@@/komorebic-no-console.exe"
    readonly property string desktopAction: "@@RUNTIME@@/bin/komorebi-window-action.exe"
    Timer { id: settle; interval: 180; onTriggered: stack.refresh() }

    ActiveWindowTracker {
        id: focus
        screenName: stack.bar.screenName
        monitorExclusive: true
    }
    KomorebiWorkspacesModel { id: workspaces; screenName: stack.bar.screenName }

    Process {
        id: query
        property int monitorIndex: -1
        property int workspaceIndex: -1
        property int coverCandidate: 0
        command: [stack.cli, "state"]
        format: "json"
        timeout: 1500
        onFinished: code => {
            if (code !== 0 || monitorIndex !== workspaces.monitorIndex
                || workspaceIndex !== stack.workspace?.index)
                return
            const state = query.data
            const mon = state?.monitors?.elements?.[monitorIndex]
            if (mon?.workspaces?.focused !== workspaceIndex)
                return
            const desk = mon.workspaces.elements[workspaceIndex]
            const target = coverCandidate
            if (target && target === stack.coverTarget) {
                stack.coverTarget = 0
                if (target === stack.foreground && desk?.tile
                    && desk.floating_windows?.elements?.length > 0 && !minimizeCovered.running) {
                    minimizeCovered.command = [stack.desktopAction, "minimize-covered",
                        String(target), String(monitorIndex), String(workspaceIndex)]
                    minimizeCovered.run()
                }
            } else if (stack.coverTarget) {
                settle.restart()
            }
            const container = desk?.monocle_container ?? desk?.containers?.elements?.[desk.containers.focused]
            if (!desk || desk.layer === "Floating") {
                stack.count = 0
                stack.selected = -1
                // Komorebi 0.1.41 can leave the floating layer selected after its last window is removed.
                const hwnd = container?.windows?.elements?.[container.windows.focused]?.hwnd
                if (desk?.tile && desk.floating_windows?.elements?.length === 0
                    && !desk.maximized_window && !state.is_paused && state.monitors.focused === monitorIndex
                    && stack.needsFocusCheck && hwnd && !recoverFocus.running) {
                    recoverFocus.command = [stack.desktopAction, "recover-focus", String(hwnd)]
                    recoverFocus.run()
                }
                return
            }
            stack.count = container?.windows?.elements?.length ?? 0
            stack.selected = container?.windows?.focused ?? -1
        }
    }
    Process {
        id: minimizeCovered
        timeout: 1000
        onRunningChanged: if (!running && stack.coverTarget) settle.restart()
    }
    Process { id: recoverFocus; timeout: 1500 }
    Process { id: action; timeout: 1500; onFinished: settle.restart() }

    Rectangle {
        anchors.fill: buttons
        anchors.margins: -2
        color: "#111213"
        radius: 7
        border.color: stack.bar.theme.colors.border
    }

    Row {
        id: buttons
        anchors.centerIn: parent
        spacing: 1
        Repeater {
            model: stack.count > 1 ? stack.count : 0
            CosmicButton {
                required property int index
                bar: stack.bar
                text: String(index + 1)
                Accessible.name: "Stack window " + text
                font.pixelSize: 13
                buttonColor: index === stack.selected ? stack.bar.theme.colors.card : "transparent"
                onClicked: stack.activate(index)
            }
        }
    }

    WheelHandler {
        enabled: stack.count > 1
        acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
        onWheel: event => {
            const move = event.angleDelta.y
            if (move !== 0) {
                stack.activate((stack.selected + (move > 0 ? stack.count - 1 : 1)) % stack.count)
                event.accepted = true
            }
        }
    }
}

