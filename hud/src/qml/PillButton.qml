import QtQuick

// Reusable Antigravity-styled rounded pill button wired to live Theme tokens.
Rectangle {
    id: root
    property string text: ""
    // Supported variants: "neutral" | "accent" | "warning" | "danger"
    property string variant: "neutral"
    property bool bold: variant !== "neutral"
    property int pixelSize: 11
    property int horizontalPadding: 16
    property int buttonHeight: 30
    property int buttonRadius: Math.min(10, theme.cornerRadius)

    signal clicked()

    readonly property bool hovered: hitArea.containsMouse

    implicitWidth: label.implicitWidth + horizontalPadding
    implicitHeight: buttonHeight
    radius: buttonRadius

    color: {
        if (variant === "accent") return theme.accent
        if (variant === "warning") return hovered ? Qt.lighter(theme.warning, 1.12) : theme.warning
        if (variant === "danger") {
            const d = Qt.color(theme.danger)
            return Qt.rgba(d.r, d.g, d.b, hovered ? 0.28 : 0.18)
        }
        return hovered ? theme.surfaceHover : theme.surfaceAlt
    }

    opacity: (variant === "accent" && hovered) ? 0.9 : 1.0

    border.width: (variant === "accent" || variant === "warning") ? 0 : 1
    border.color: {
        if (variant === "danger") return theme.danger
        return hovered ? theme.borderHover : theme.border
    }

    Behavior on color { ColorAnimation { duration: 100 } }
    Behavior on border.color { ColorAnimation { duration: 100 } }
    Behavior on opacity { NumberAnimation { duration: 100 } }

    Text {
        id: label
        anchors.centerIn: parent
        text: root.text
        font.pixelSize: root.pixelSize
        font.bold: root.bold
        color: {
            if (root.variant === "accent") return theme.accentForeground
            if (root.variant === "warning") return theme.background
            if (root.variant === "danger") return Qt.lighter(theme.danger, 1.35)
            return theme.foreground
        }
    }

    MouseArea {
        id: hitArea
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: root.clicked()
    }
}
