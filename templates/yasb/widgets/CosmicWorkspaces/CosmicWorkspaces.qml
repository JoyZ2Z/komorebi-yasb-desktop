// Based on YASB 3.0.0 Dev (6c57d5f0), KomorebiWorkspaces.qml.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import Yasb
import Yasb.Bar
import Yasb.Themes

Item {
    id: komorebiWorkspaces
    property bool readyLogged: false

    component AppIcons: QtObject {
        property bool enabledPopulated
        property bool enabledActive
        property int size
        property int maxIcons
        property bool hideLabel
        property bool hideDuplicates
        property bool hideFloating
    }

    component Settings: QtObject {
        required property Theme theme

        property string offlineLabel: "Offline"
        property bool hideIfOffline: false
        // Button text for workspaces without windows, with windows, and the one the monitor shows.
        // Each can use {name}, {index} and {monitor_index}
        property string emptyLabel: "{name}"
        property string populatedLabel: "{name}"
        property string activeLabel: "{name}"
        // The {name} of a workspace komorebi has no name for. Can use {index} and {monitor_index}, empty for the index
        property string defaultName: ""
        // Counts {index} and {monitor_index} from 0 instead of 1
        property bool zeroBasedIndex: false
        property bool hideEmptyWorkspaces: false
        // Shown after the buttons while komorebi's float override is on, empty for never
        property string floatOverrideLabel: ""
        // Shows the layer of the workspace on this monitor after the buttons, Tiling or Floating
        property bool showWorkspaceLayer: false
        property string tilingLabel: "Tiling"
        property string floatingLabel: "Floating"
        // Scroll over the widget to switch workspaces: down for the next one, up for the previous one
        property bool enableScrollSwitching: true
        property bool reverseScrollDirection: false
        // The background of the workspace the monitor shows, and of a hovered one
        property color activeColor: theme.colors.selected
        property color hoveredColor: theme.colors.hover
        // How strongly workspaces without windows are dimmed
        property real emptyOpacity: 0.5
        // Space around each button's label and icons, in pixels
        property int horizontalPadding: 8
        property int verticalPadding: 4
        property int spacing: 2
        property AppIcons appIcons: AppIcons {
            // Show the icons of the windows in each workspace with windows, and in the one the monitor shows
            enabledPopulated: false
            enabledActive: false
            // In pixels
            size: 16
            // The most icons a workspace shows, 0 for all of them
            maxIcons: 0
            // Leaves out the label of a workspace that shows icons
            hideLabel: false
            // One icon per app, and none for floating windows
            hideDuplicates: false
            hideFloating: true
        }
        // Text on the bar takes the theme's colour, and labels the bar's font; parts set in font replace the bar's
        property color textColor: theme.colors.text
        property font font
    }

    required property BarBase bar
    readonly property Theme theme: bar.theme
    readonly property Settings settings: Settings {
        theme: komorebiWorkspaces.theme
    }

    readonly property QtObject model: workspaceModel
    readonly property bool dark: theme.dark
    readonly property bool vertical: bar.vertical
    readonly property bool shown: workspaceModel.connected || (!settings.hideIfOffline && settings.offlineLabel !== "")
    // The workspace clicked or scrolled to shows as active at once. komorebi reports the switch a moment later, and
    // until then the old workspace would still look active
    property int switchingTo: -1
    readonly property var activeWorkspace: workspaceModel.workspaces.find(
        workspace => switchingTo >= 0 ? workspace.index === switchingTo : workspace.active) ?? null
    readonly property int activeIndex: activeWorkspace?.index ?? -1
    property real scrolled: 0

    // The model can replace all delegates on a workspace snapshot. Keep the
    // animation here so a second switch continues from the visible position.
    readonly property int dotSize: 10
    readonly property int inset: 2
    readonly property int extra: 20
    readonly property int stride: dotSize + 2 * inset + settings.spacing
    readonly property int slideTarget: workspaceModel.connected && !vertical && !settings.hideEmptyWorkspaces
        ? activeIndex : -1
    readonly property int slotCount: workspaceModel.workspaces.length
    property int previousTarget: -1
    property real travel: 0
    // The interval after the last dot joins the right and left ends.
    readonly property real pillIndex: slotCount > 0 ? (travel % slotCount + slotCount) % slotCount : 0
    readonly property real wrap: Math.max(0, pillIndex - (slotCount - 1))

    function dotShift(index: int): real {
        if (wrap > 0) {
            if (index === 0) return Math.min(0.5, wrap)
            if (index === slotCount - 1) return Math.max(0.5, wrap)
            return wrap
        }
        return Math.max(0, Math.min(1, index - pillIndex + 0.5))
    }

    // Only the visual position follows the preview. Actual activation, mouse
    // targets and the wheel still follow Komorebi's committed workspace.
    property int previewSource: -1
    property int previewTarget: -1

    Connections {
        target: komorebiWorkspaces.Window.window
        ignoreUnknownSignals: true
        function onWorkspacePan(route: int, value: int) {
            komorebiWorkspaces.followPreview(route, value)
        }
    }

    function followPreview(route: int, value: int) {
        if (slideTarget < 0 || slotCount < 2 || switchingTo >= 0)
            return
        const source = route >> 1
        const step = (route & 1) ? 1 : -1
        const target = (source + step + slotCount) % slotCount
        if (source >= slotCount || (source !== slideTarget && source !== previewSource
                && !(handoff.running && source === previewTarget)))
            return
        if (value === 10002) {
            resetSlide()
            return
        }
        slide.stop()
        handoff.stop()
        previewSource = source
        previewTarget = target
        travel = source + step * Math.min(value, 10000) / 10000
        if (value === 10001)
            handoff.start()
    }

    // Only arm after commit, never while a stationary finger holds a preview.
    Timer {
        id: handoff
        interval: 650
        onTriggered: komorebiWorkspaces.resetSlide()
    }

    function resetSlide() {
        slide.stop()
        handoff.stop()
        previewSource = previewTarget = -1
        previousTarget = slideTarget
        travel = Math.max(0, slideTarget)
    }
    Component.onCompleted: resetSlide()
    onSlotCountChanged: resetSlide()
    onSlideTargetChanged: {
        if (previewSource >= 0 && slideTarget === previewSource && switchingTo < 0)
            return
        if (previewSource >= 0 || slideTarget < 0 || previousTarget < 0 || previousTarget >= slotCount) {
            resetSlide()
            return
        }
        slide.stop()
        const last = slotCount - 1
        const from = pillIndex
        let destination = slideTarget
        if (from === slideTarget) {
            resetSlide()
            return
        }
        if (from > last) {
            // A reversal or another step arrived while the pill straddles the seam.
            if (slideTarget < last / 2) destination += slotCount
        } else if (slotCount > 2 && previousTarget === 0 && slideTarget === last) {
            destination = -1
        } else if (slotCount > 2 && previousTarget === last && slideTarget === 0) {
            destination = slotCount
        }
        previousTarget = slideTarget
        travel = from
        slide.to = destination
        slide.start()
    }

    NumberAnimation {
        id: slide
        target: komorebiWorkspaces
        property: "travel"
        duration: 155
        easing.type: Easing.OutCubic
    }

    implicitWidth: !shown ? 0 : workspaceModel.connected ? buttons.implicitWidth : offline.implicitWidth
    implicitHeight: !shown ? 0 : workspaceModel.connected ? buttons.implicitHeight : offline.implicitHeight
    visible: shown

    function label(workspace: var): string {
        const offset = settings.zeroBasedIndex ? 0 : 1
        const values = { name: "", index: workspace.index + offset, monitor_index: workspaceModel.monitorIndex + offset }
        const fill = template => template.replace(/\{(name|index|monitor_index)\}/g, (_, key) => values[key])
        values.name = workspace.name || fill(settings.defaultName) || String(values.index)
        return fill(workspace.index === activeIndex ? settings.activeLabel : workspace.populated ? settings.populatedLabel : settings.emptyLabel)
    }

    function switchTo(index: int) {
        if (index === activeIndex)
            return
        switchingTo = index
        switchTimeout.restart()
        workspaceModel.activateWorkspace(index)
    }

    Connections {
        target: workspaceModel

        function onDataChanged() {
            if (!workspaceModel.connected || workspaceModel.workspaces[komorebiWorkspaces.switchingTo]?.active)
                komorebiWorkspaces.switchingTo = -1
            if (workspaceModel.connected && !komorebiWorkspaces.readyLogged && workspaceModel.workspaces.length > 0) {
                komorebiWorkspaces.readyLogged = true
                Qt.callLater(() => {
                    const delegates = buttons.children.filter(item => item.objectName?.startsWith("workspace-"))
                    console.info("Cosmic Workspaces ready: " + delegates.length + " buttons; "
                        + komorebiWorkspaces.activeIndex + " active; "
                        + (komorebiWorkspaces.vertical ? "vertical" : "horizontal")
                        + "; wheel=" + komorebiWorkspaces.settings.enableScrollSwitching)
                })
            }
        }
    }

    Timer {
        id: switchTimeout

        // komorebi didn't switch, so the workspace it shows is active again
        interval: 1500
        onTriggered: komorebiWorkspaces.switchingTo = -1
    }

    KomorebiWorkspacesModel {
        id: workspaceModel

        screenName: komorebiWorkspaces.bar.screenName
        appIcons: ({
            enabledPopulated: komorebiWorkspaces.settings.appIcons.enabledPopulated,
            enabledActive: komorebiWorkspaces.settings.appIcons.enabledActive,
            maxIcons: komorebiWorkspaces.settings.appIcons.maxIcons,
            hideDuplicates: komorebiWorkspaces.settings.appIcons.hideDuplicates,
            hideFloating: komorebiWorkspaces.settings.appIcons.hideFloating
        })
    }

    Label {
        id: offline

        objectName: "offline"
        anchors.centerIn: parent
        visible: !workspaceModel.connected && komorebiWorkspaces.shown
        text: komorebiWorkspaces.settings.offlineLabel
        textFormat: Text.PlainText
        color: komorebiWorkspaces.settings.textColor
        font.pixelSize: 10
    }

    Flow {
        id: buttons

        anchors.centerIn: parent
        flow: komorebiWorkspaces.vertical ? Flow.TopToBottom : Flow.LeftToRight
        spacing: komorebiWorkspaces.settings.spacing
        visible: workspaceModel.connected

        Repeater {
            model: workspaceModel.workspaces

            delegate: AbstractButton {
                id: button

                required property var modelData
                readonly property bool active: modelData.index === komorebiWorkspaces.activeIndex

                objectName: "workspace-" + modelData.index
                visible: !komorebiWorkspaces.settings.hideEmptyWorkspaces || active || modelData.populated
                implicitWidth: komorebiWorkspaces.dotSize + 2 * komorebiWorkspaces.inset
                    + (active ? komorebiWorkspaces.extra : 0)
                implicitHeight: 28
                hoverEnabled: true
                Accessible.name: komorebiWorkspaces.label(modelData)
                onClicked: komorebiWorkspaces.switchTo(modelData.index)

                HoverHandler {
                    cursorShape: Qt.PointingHandCursor
                }

                background: Item {
                    Rectangle {
                        // Keep hit targets in their final layout. Each dot passes
                        // under the pill while it moves from one side to the other.
                        readonly property bool sliding: komorebiWorkspaces.slideTarget >= 0
                        anchors.verticalCenter: parent.verticalCenter
                        x: !sliding ? (button.width - width) / 2
                            : button.modelData.index * komorebiWorkspaces.stride - button.x + komorebiWorkspaces.inset
                            + komorebiWorkspaces.extra * komorebiWorkspaces.dotShift(button.modelData.index)
                        width: height + (!sliding && button.active ? komorebiWorkspaces.extra : 0)
                        height: komorebiWorkspaces.dotSize
                        radius: height / 2
                        color: !sliding && button.active ? komorebiWorkspaces.settings.activeColor
                            : button.hovered || button.visualFocus ? komorebiWorkspaces.settings.hoveredColor
                            : button.modelData.populated ? komorebiWorkspaces.theme.colors.textSecondary
                            : komorebiWorkspaces.theme.colors.border
                    }
                }

                contentItem: Row {
                    visible: false
                    spacing: 4

                    Label {
                        objectName: "label"
                        anchors.verticalCenter: parent.verticalCenter
                        visible: !komorebiWorkspaces.settings.appIcons.hideLabel || button.modelData.icons.length === 0
                        text: komorebiWorkspaces.label(button.modelData)
                        textFormat: Text.PlainText
                        color: komorebiWorkspaces.settings.textColor
                        font: komorebiWorkspaces.settings.font
                        opacity: button.active || button.modelData.populated ? 1 : komorebiWorkspaces.settings.emptyOpacity
                    }

                    Repeater {
                        model: button.modelData.icons

                        delegate: Image {
                            required property var modelData

                            objectName: "app-icon"
                            // The Repeater makes each icon before the Row takes it, and lets go of it first
                            anchors.verticalCenter: parent?.verticalCenter
                            width: Math.max(1, komorebiWorkspaces.settings.appIcons.size)
                            height: width
                            sourceSize: Qt.size(width, height)
                            source: modelData.source
                        }
                    }
                }
            }
        }

        // The same padding as the buttons lines the text up with their labels
        Label {
            objectName: "float-override"
            leftPadding: komorebiWorkspaces.settings.horizontalPadding
            rightPadding: komorebiWorkspaces.settings.horizontalPadding
            topPadding: komorebiWorkspaces.settings.verticalPadding
            bottomPadding: komorebiWorkspaces.settings.verticalPadding
            visible: workspaceModel.floatOverride && komorebiWorkspaces.activeWorkspace !== null && text !== ""
            text: komorebiWorkspaces.settings.floatOverrideLabel
            textFormat: Text.PlainText
            color: komorebiWorkspaces.settings.textColor
            font: komorebiWorkspaces.settings.font
        }

        Label {
            objectName: "layer"
            leftPadding: komorebiWorkspaces.settings.horizontalPadding
            rightPadding: komorebiWorkspaces.settings.horizontalPadding
            topPadding: komorebiWorkspaces.settings.verticalPadding
            bottomPadding: komorebiWorkspaces.settings.verticalPadding
            visible: komorebiWorkspaces.settings.showWorkspaceLayer && text !== ""
            text: komorebiWorkspaces.activeWorkspace?.layer === "Tiling" ? komorebiWorkspaces.settings.tilingLabel
                : komorebiWorkspaces.activeWorkspace?.layer === "Floating" ? komorebiWorkspaces.settings.floatingLabel : ""
            textFormat: Text.PlainText
            color: komorebiWorkspaces.settings.textColor
            font: komorebiWorkspaces.settings.font
        }
    }

    // Only clip the highlight, leaving the original buttons and hit targets intact.
    Item {
        id: track
        visible: komorebiWorkspaces.slideTarget >= 0
        x: buttons.x
        width: komorebiWorkspaces.slotCount * komorebiWorkspaces.stride + komorebiWorkspaces.extra
            - komorebiWorkspaces.settings.spacing
        height: komorebiWorkspaces.dotSize
        anchors.verticalCenter: buttons.verticalCenter
        clip: true

        Rectangle {
            id: pill
            objectName: "active-pill"
            x: komorebiWorkspaces.inset + komorebiWorkspaces.pillIndex * komorebiWorkspaces.stride
                + komorebiWorkspaces.wrap * komorebiWorkspaces.extra
            width: height + komorebiWorkspaces.extra
            height: track.height
            radius: height / 2
            color: komorebiWorkspaces.settings.activeColor
        }
        Rectangle {
            visible: komorebiWorkspaces.wrap > 0
            x: pill.x - track.width - komorebiWorkspaces.settings.spacing
            width: pill.width
            height: pill.height
            radius: pill.radius
            color: pill.color
        }
    }

    WheelHandler {
        enabled: komorebiWorkspaces.settings.enableScrollSwitching && workspaceModel.connected
        acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
        onWheel: event => {
            // A touchpad scrolls in small steps, which add up to one workspace per mouse wheel notch
            komorebiWorkspaces.scrolled += event.angleDelta.y || event.angleDelta.x
            if (Math.abs(komorebiWorkspaces.scrolled) < 120)
                return
            const delta = komorebiWorkspaces.settings.reverseScrollDirection ? -komorebiWorkspaces.scrolled : komorebiWorkspaces.scrolled
            komorebiWorkspaces.scrolled = 0
            // From the workspace shown as active, so each notch moves one on before komorebi has caught up.
            // Up goes to the previous workspace and down to the next, both wrapping around
            const count = workspaceModel.workspaces.length
            if (komorebiWorkspaces.activeIndex >= 0)
                komorebiWorkspaces.switchTo((komorebiWorkspaces.activeIndex + (delta > 0 ? count - 1 : 1)) % count)
        }
    }
}
