pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import Yasb
import Yasb.Bar
import Yasb.Common
import "../../shared"

CosmicButton {
    id: todo
    property var tasks: []
    property bool showCount: false
    property int editing: -1
    property string status: ""
    property var categories: [
        { key: "default", label: "General" },
        { key: "soon", label: "Complete soon" },
        { key: "today", label: "Today" },
        { key: "urgent", label: "Urgent" },
        { key: "important", label: "Important" }
    ]
    readonly property var tool: ["@@PWSH@@", "-NoLogo", "-NoProfile", "-NonInteractive",
        "-File", Environment.value("YASB_CONFIG_HOME") + "/actions/TodoData.ps1"]

    text: showCount ? "Todo " + tasks.filter(task => task.completed).length + "/" + tasks.length : "\uf0ae"
    Accessible.name: "Todo"
    textColor: bar.theme.colors.success
    buttonColor: bar.theme.colors.card
    font.family: showCount ? "Segoe UI Variable" : "CaskaydiaCove NFP"
    font.pixelSize: showCount ? 14 : 16
    onClicked: {
        if (panel.visible) {
            panel.close()
            return
        }
        const origin = mapToGlobal(0, height)
        const screen = todo.Screen
        panel.x = Math.min(origin.x, screen.virtualX + screen.width - panel.width - 6)
        panel.y = origin.y + 5
        panel.open()
    }

    TapHandler {
        acceptedButtons: Qt.RightButton
        onTapped: todo.showCount = !todo.showCount
    }

    function startEdit(index) {
        const task = tasks[index]
        editing = index
        titleField.text = task?.title || ""
        detailField.text = task?.description || ""
        dueField.text = task?.due_date || ""
        const categoryIndex = categories.findIndex(item => item.key === task?.category)
        categoryBox.currentIndex = categoryIndex >= 0 ? categoryIndex : 0
        titleField.forceActiveFocus()
    }

    function save(items) {
        if (writer.running)
            return
        tasks = items
        writer.command = tool.concat(["-Mode", "Write", "-Payload", JSON.stringify(items)])
        writer.run()
    }

    function commit() {
        const title = titleField.text.trim()
        if (!title || writer.running)
            return
        const items = tasks.slice()
        const task = editing >= 0 ? Object.assign({}, items[editing]) : {
            id: String(Date.now()), created_at: new Date().toISOString(), completed: false, order: items.length
        }
        task.title = title
        task.description = detailField.text.trim()
        task.category = categoryBox.currentValue
        task.due_date = dueField.text.trim() || null
        if (editing >= 0)
            items[editing] = task
        else
            items.push(task)
        editing = -1
        titleField.clear()
        detailField.clear()
        dueField.clear()
        categoryBox.currentIndex = 0
        save(items)
    }

    Process {
        id: reader
        command: todo.tool.concat(["-Mode", "Read"])
        timeout: 4000
        onFinished: code => {
            try {
                const items = JSON.parse(reader.output)
                if (code !== 0 || !Array.isArray(items))
                    throw new Error("Expected an array of tasks")
                todo.tasks = items
                console.info("Cosmic Todo ready: " + items.length + " items")
            } catch (error) {
                todo.status = "Could not read tasks"
                console.warn("Cosmic Todo could not read the isolated data")
            }
        }
    }
    Process {
        id: writer
        timeout: 4000
        onFinished: code => { todo.status = code === 0 ? "" : "Could not save tasks" }
    }

    Component.onCompleted: reader.run()
    Component.onDestruction: panel.hide()

    BackdropPopup {
        id: panel
        anchor: todo
        theme: todo.bar.theme
        backdropItem: background
        width: 392
        height: 434
        font.family: "Segoe UI Variable"
        font.pixelSize: 14

        Rectangle {
            id: background
            anchors.fill: parent
            color: todo.bar.theme.popup.background
            border.color: todo.bar.theme.popup.border
            radius: 8

            Column {
                id: content
                anchors.fill: parent
                anchors.margins: 12
                spacing: 7

                Row {
                    width: parent.width
                    spacing: 10
                    Label {
                        text: "Todo"
                        font.bold: true
                        font.pixelSize: 17
                        color: todo.bar.theme.colors.text
                    }
                    Label {
                        text: todo.tasks.length + " tasks"
                        color: todo.bar.theme.colors.textSecondary
                    }
                }

                TextField {
                    id: titleField
                    width: parent.width
                    placeholderText: todo.editing >= 0 ? "Edit task" : "New task"
                    onAccepted: todo.commit()
                }

                TextField {
                    id: detailField
                    width: parent.width
                    placeholderText: "Description"
                }

                Row {
                    width: parent.width
                    spacing: 5
                    ComboBox {
                        id: categoryBox
                        width: 129
                        model: todo.categories
                        textRole: "label"
                        valueRole: "key"
                    }
                    TextField {
                        id: dueField
                        width: 108
                        placeholderText: "YYYY-MM-DD"
                        validator: RegularExpressionValidator { regularExpression: /^(\d{0,4}(-\d{0,2}){0,2})?$/ }
                    }
                    Button {
                        text: todo.editing >= 0 ? "Save" : "Add"
                        enabled: titleField.text.trim() !== "" && !writer.running
                        onClicked: todo.commit()
                    }
                }

                Label {
                    visible: todo.status !== ""
                    text: todo.status
                    color: todo.bar.theme.colors.warning
                }

                ListView {
                    id: list
                    width: parent.width
                    height: Math.max(0, content.height - y)
                    clip: true
                    spacing: 4
                    model: todo.tasks
                    ScrollBar.vertical: ScrollBar {}

                    delegate: Rectangle {
                        id: taskRow
                        required property int index
                        required property var modelData
                        width: list.width - 7
                        height: description.visible ? 55 : 46
                        color: todo.bar.theme.colors.card
                        radius: 6

                        CheckBox {
                            id: check
                            anchors.left: parent.left
                            anchors.verticalCenter: parent.verticalCenter
                            checked: Boolean(taskRow.modelData.completed)
                            enabled: !writer.running
                            onClicked: {
                                const items = todo.tasks.slice()
                                items[taskRow.index] = Object.assign({}, items[taskRow.index], { completed: checked })
                                todo.save(items)
                            }
                        }

                        Column {
                            anchors.left: check.right
                            anchors.right: actions.left
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.rightMargin: 4
                            spacing: 3

                            Label {
                                width: parent.width
                                text: taskRow.modelData.title
                                textFormat: Text.PlainText
                                elide: Text.ElideRight
                                font.strikeout: Boolean(taskRow.modelData.completed)
                                color: todo.bar.theme.colors.text
                            }

                            Label {
                                id: description
                                width: parent.width
                                visible: text !== ""
                                text: [taskRow.modelData.description, taskRow.modelData.due_date].filter(Boolean).join(" · ")
                                textFormat: Text.PlainText
                                elide: Text.ElideRight
                                color: todo.bar.theme.colors.textSecondary
                            }
                        }

                        Row {
                            id: actions
                            anchors.right: parent.right
                            anchors.rightMargin: 2
                            anchors.verticalCenter: parent.verticalCenter
                            Button { text: "Edit"; onClicked: todo.startEdit(taskRow.index) }
                            Button {
                                text: "×"
                                Accessible.name: "Delete task"
                                enabled: !writer.running
                                onClicked: {
                                    todo.editing = -1
                                    todo.save(todo.tasks.filter((_, index) => index !== taskRow.index))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
