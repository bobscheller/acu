import QtQuick
import QtQuick.Shapes

Item {
    id: cursorRoot
    anchors.fill: parent

    property real targetX: (hud.cursorNormX / 1000.0) * cursorRoot.width
    property real targetY: (hud.cursorNormY / 1000.0) * cursorRoot.height

    // Click / scroll expanding ripple
    Rectangle {
        id: ripple
        property real rx: (hud.rippleNormX / 1000.0) * cursorRoot.width
        property real ry: (hud.rippleNormY / 1000.0) * cursorRoot.height
        x: rx - width / 2
        y: ry - height / 2
        width: 12
        height: 12
        radius: width / 2
        color: "transparent"
        border.width: 2
        border.color: theme.accent
        opacity: 0.0
        visible: opacity > 0.01

        SequentialAnimation {
            id: rippleAnim
            ParallelAnimation {
                NumberAnimation { target: ripple; property: "width"; from: 12; to: 52; duration: 360; easing.type: Easing.OutCubic }
                NumberAnimation { target: ripple; property: "height"; from: 12; to: 52; duration: 360; easing.type: Easing.OutCubic }
                NumberAnimation { target: ripple; property: "opacity"; from: 0.95; to: 0.0; duration: 360; easing.type: Easing.OutQuad }
            }
        }
    }

    Connections {
        target: hud
        function onRippleTriggered() {
            rippleAnim.restart()
        }
    }

    // Animated Agent Virtual Cursor
    Item {
        id: pointerContainer
        objectName: "agentPointerContainer"
        visible: hud.cursorVisible
        x: cursorRoot.targetX
        y: cursorRoot.targetY

        Behavior on x {
            enabled: pointerContainer.visible && cursorRoot.width > 0
            NumberAnimation { duration: 100; easing.type: Easing.OutCubic }
        }
        Behavior on y {
            enabled: pointerContainer.visible && cursorRoot.height > 0
            NumberAnimation { duration: 100; easing.type: Easing.OutCubic }
        }

        Shape {
            width: 26
            height: 28
            antialiasing: true

            ShapePath {
                strokeWidth: 2
                strokeColor: theme.surface
                fillColor: theme.cursor
                startX: 0; startY: 0
                PathLine { x: 0; y: 22 }
                PathLine { x: 6; y: 17 }
                PathLine { x: 11; y: 25 }
                PathLine { x: 14; y: 23 }
                PathLine { x: 9; y: 15 }
                PathLine { x: 17; y: 15 }
                PathLine { x: 0; y: 0 }
            }
        }
    }
}
