pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import Yasb
import Yasb.Bar
import "../../shared"

Item {
    id: stack
    required property BarBase bar
    readonly property int count: workspace?.layer === "Floating" ? 0 : (workspace?.stackSize ?? 0)
    readonly property int selected: workspace?.stackIndex ?? -1
    property var foreground: focus.window.hwnd ?? 0
    property var workspace: workspaces.workspaces.find(item => item.active)
    property bool coverTracking: false
    property var coverTarget: 0
    readonly property string coverWorkspaceKey: workspaces.connected && !workspaces.paused
        && workspace?.tile === true && workspaces.monitorIndex >= 0
        ? workspaces.monitorIndex + ":" + workspace.index : ""
    readonly property bool needsFocusCheck: workspace?.tile === true
        && workspace.layer === "Floating" && workspace.windowCount > 0
    implicitWidth: count > 1 ? buttons.implicitWidth + 4 : 0
    implicitHeight: 26
    visible: count > 1

    function refresh() {
        const desk = stack.workspace
        if (!desk || !desk.focused || !stack.coverWorkspaceKey)
            return
        const target = coverTarget
        if (target && target === foreground && desk.floatCount > 0 && !minimizeCovered.running) {
            coverTarget = 0
            minimizeCovered.command = [desktopAction, "minimize-covered", String(target),
                                       String(workspaces.monitorIndex), String(desk.index)]
            minimizeCovered.run()
        } else if (needsFocusCheck && desk.floatCount === 0 && !desk.maximized
                   && desk.tiledHwnd && !recoverFocus.running) {
            recoverFocus.command = [desktopAction, "recover-focus", String(desk.tiledHwnd)]
            recoverFocus.run()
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
        if ((coverTarget && workspace?.floatCount > 0) || needsFocusCheck)
            settle.restart()
    }
    onWorkspaceChanged: if ((coverTarget && workspace?.floatCount > 0) || needsFocusCheck) settle.restart()
    onNeedsFocusCheckChanged: if (needsFocusCheck) settle.restart()
    Component.onCompleted: {
        coverTracking = true
        if (needsFocusCheck) settle.start()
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

