import QtQuick
import QtQuick.Shapes
import QtQuick.Window

Window {
    id: overlayWindow
    width: Screen.width > 0 ? Screen.width : 1280
    height: Screen.height > 0 ? Screen.height : 800
    visible: false
    color: "transparent"

    Item {
        id: canvasRoot
        anchors.fill: parent
        visible: !hud.cleanCaptureActive
        opacity: hud.cleanCaptureActive ? 0.0 : 1.0

        function roleColor(role) {
            if (role === "danger") return theme.danger
            if (role === "warning") return theme.warning
            if (role === "info") return theme.success
            return theme.accent
        }

        Repeater {
            model: hud.annotations

            delegate: Item {
                id: annItem
                anchors.fill: parent

                property string kind: modelData.kind || "highlight_box"
                property color tone: canvasRoot.roleColor(modelData.colorRole || "accent")
                property real px: (modelData.x / 1000.0) * canvasRoot.width
                property real py: (modelData.y / 1000.0) * canvasRoot.height
                property real pw: Math.max(24, (modelData.width / 1000.0) * canvasRoot.width)
                property real ph: Math.max(24, (modelData.height / 1000.0) * canvasRoot.height)
                property real tx: (modelData.toX / 1000.0) * canvasRoot.width
                property real ty: (modelData.toY / 1000.0) * canvasRoot.height
                property string labelText: modelData.label || ""

                // 1. highlight_box
                Rectangle {
                    visible: annItem.kind === "highlight_box"
                    x: annItem.px - width / 2
                    y: annItem.py - height / 2
                    width: annItem.pw
                    height: annItem.ph
                    radius: Math.min(6, theme.radius)
                    color: Qt.rgba(annItem.tone.r, annItem.tone.g, annItem.tone.b, 0.14)
                    border.width: 2.5
                    border.color: annItem.tone

                    Rectangle {
                        visible: annItem.labelText.length > 0
                        anchors.bottom: parent.top
                        anchors.bottomMargin: 6
                        anchors.left: parent.left
                        implicitWidth: boxLbl.implicitWidth + 14
                        implicitHeight: 24
                        radius: Math.min(4, theme.radius)
                        color: theme.darkBackground
                        border.width: 1
                        border.color: annItem.tone

                        Text {
                            id: boxLbl
                            anchors.centerIn: parent
                            text: annItem.labelText
                            color: theme.foreground
                            font.pixelSize: 12
                            font.bold: true
                        }
                    }
                }

                // 2. pulse_ring
                Rectangle {
                    id: pulseCircle
                    visible: annItem.kind === "pulse_ring"
                    property real diameter: Math.max(36, Math.min(annItem.pw, annItem.ph))
                    x: annItem.px - width / 2
                    y: annItem.py - height / 2
                    width: diameter
                    height: diameter
                    radius: width / 2
                    color: Qt.rgba(annItem.tone.r, annItem.tone.g, annItem.tone.b, 0.10)
                    border.width: 3
                    border.color: annItem.tone

                    SequentialAnimation on scale {
                        running: pulseCircle.visible
                        loops: Animation.Infinite
                        NumberAnimation { from: 0.92; to: 1.12; duration: 750; easing.type: Easing.InOutSine }
                        NumberAnimation { from: 1.12; to: 0.92; duration: 750; easing.type: Easing.InOutSine }
                    }
                }

                // 3. arrow
                Shape {
                    visible: annItem.kind === "arrow"
                    anchors.fill: parent
                    antialiasing: true

                    property real dx: annItem.tx - annItem.px
                    property real dy: annItem.ty - annItem.py
                    property real ang: Math.atan2(dy, dx)
                    property real headLen: 14

                    ShapePath {
                        strokeWidth: 3.5
                        strokeColor: annItem.tone
                        fillColor: "transparent"
                        startX: annItem.px
                        startY: annItem.py
                        PathLine { x: annItem.tx; y: annItem.ty }
                    }

                    ShapePath {
                        strokeWidth: 0
                        fillColor: annItem.tone
                        startX: annItem.tx
                        startY: annItem.ty
                        PathLine {
                            x: annItem.tx - 14 * Math.cos(Math.atan2(annItem.ty - annItem.py, annItem.tx - annItem.px) - 0.45)
                            y: annItem.ty - 14 * Math.sin(Math.atan2(annItem.ty - annItem.py, annItem.tx - annItem.px) - 0.45)
                        }
                        PathLine {
                            x: annItem.tx - 14 * Math.cos(Math.atan2(annItem.ty - annItem.py, annItem.tx - annItem.px) + 0.45)
                            y: annItem.ty - 14 * Math.sin(Math.atan2(annItem.ty - annItem.py, annItem.tx - annItem.px) + 0.45)
                        }
                        PathLine { x: annItem.tx; y: annItem.ty }
                    }

                    Rectangle {
                        visible: annItem.labelText.length > 0
                        x: Math.max(12, Math.min(canvasRoot.width - width - 12, annItem.px - width / 2))
                        y: Math.max(12, Math.min(canvasRoot.height - height - 12, annItem.py - height - 6))
                        implicitWidth: arrLbl.implicitWidth + 14
                        implicitHeight: 24
                        radius: Math.min(4, theme.radius)
                        color: theme.darkBackground
                        border.width: 1
                        border.color: annItem.tone

                        Text {
                            id: arrLbl
                            anchors.centerIn: parent
                            text: annItem.labelText
                            color: theme.foreground
                            font.pixelSize: 12
                            font.bold: true
                        }
                    }
                }

                // 4. callout
                Item {
                    visible: annItem.kind === "callout"
                    x: Math.max(12, Math.min(canvasRoot.width - calloutCard.width - 12, annItem.px + 12))
                    y: Math.max(12, Math.min(canvasRoot.height - calloutCard.height - 12, annItem.py - calloutCard.height - 10))

                    Rectangle {
                        id: calloutCard
                        width: Math.min(320, calloutText.implicitWidth + 24)
                        height: calloutText.implicitHeight + 16
                        color: theme.darkBackground
                        radius: theme.radius
                        border.width: 1
                        border.color: annItem.tone

                        Rectangle {
                            width: 4
                            height: parent.height
                            color: annItem.tone
                        }

                        Text {
                            id: calloutText
                            anchors.fill: parent
                            anchors.leftMargin: 12
                            anchors.rightMargin: 10
                            verticalAlignment: Text.AlignVCenter
                            wrapMode: Text.WordWrap
                            text: annItem.labelText
                            color: theme.foreground
                            font.pixelSize: 12
                        }
                    }
                }

                // 5. step_badge
                Item {
                    visible: annItem.kind === "step_badge"
                    x: annItem.px - 14
                    y: annItem.py - 14

                    Rectangle {
                        id: badgeCircle
                        width: 28
                        height: 28
                        radius: 14
                        color: annItem.tone
                        border.width: 2
                        border.color: theme.darkBackground

                        Text {
                            anchors.centerIn: parent
                            text: String(modelData.stepIndex || 1)
                            color: "#000000"
                            font.pixelSize: 13
                            font.bold: true
                        }
                    }

                    Rectangle {
                        visible: annItem.labelText.length > 0
                        anchors.left: badgeCircle.right
                        anchors.leftMargin: 6
                        anchors.verticalCenter: badgeCircle.verticalCenter
                        implicitWidth: Math.min(260, stepLbl.implicitWidth + 14)
                        implicitHeight: 24
                        radius: Math.min(4, theme.radius)
                        color: theme.darkBackground
                        border.width: 1
                        border.color: annItem.tone

                        Text {
                            id: stepLbl
                            anchors.fill: parent
                            anchors.leftMargin: 7
                            anchors.rightMargin: 7
                            verticalAlignment: Text.AlignVCenter
                            text: annItem.labelText
                            color: theme.foreground
                            font.pixelSize: 11
                            elide: Text.ElideRight
                        }
                    }
                }
            }
        }

        AgentCursor {
            id: cursorLayer
        }

        // Click-through tooltip rendered below hovered ControlPill buttons
        Rectangle {
            id: hudTooltip
            objectName: "hudTooltip"
            visible: hud.tooltipText.length > 0 && !hud.minimized
            z: 200
            x: Math.max(8, Math.min(canvasRoot.width - width - 8, hud.tooltipX - width / 2))
            y: Math.max(8, Math.min(canvasRoot.height - height - 8, hud.tooltipY))
            implicitWidth: tipText.implicitWidth + 18
            implicitHeight: 26
            radius: 8
            color: "#F51A1A22"
            border.width: 1
            border.color: "#363644"

            Text {
                id: tipText
                anchors.centerIn: parent
                text: hud.tooltipText
                color: "#E4E4EA"
                font.pixelSize: 11
            }
        }
    }
}
