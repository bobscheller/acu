import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Layouts

Rectangle {
    id: card
    visible: hud.hasConfirmation
    color: theme.surface
    border.color: theme.warning
    border.width: 1
    radius: Math.min(12, theme.cornerRadius)
    implicitHeight: layout.implicitHeight + 20

    ColumnLayout {
        id: layout
        anchors.fill: parent
        anchors.margins: 10
        spacing: 8

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Rectangle {
                color: {
                    const w = Qt.color(theme.warning)
                    return Qt.rgba(w.r, w.g, w.b, 0.18)
                }
                border.color: theme.warning
                border.width: 1
                radius: Math.min(8, theme.cornerRadius)
                implicitWidth: catLabel.implicitWidth + 14
                implicitHeight: 22

                Text {
                    id: catLabel
                    anchors.centerIn: parent
                    text: (hud.confirmationCategory || "CONFIRM").toUpperCase()
                    color: theme.warning
                    font.pixelSize: 10
                    font.bold: true
                }
            }

            Text {
                Layout.fillWidth: true
                text: hud.confirmationReason
                color: theme.foreground
                font.pixelSize: 12
                font.weight: Font.Medium
                elide: Text.ElideRight
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Text {
                Layout.fillWidth: true
                text: hud.confirmationAction + (hud.confirmationIntent ? " — " + hud.confirmationIntent : "")
                color: theme.muted
                font.pixelSize: 11
                elide: Text.ElideRight
            }

            PillButton {
                text: qsTr("Deny")
                variant: "danger"
                horizontalPadding: 20
                buttonHeight: 28
                buttonRadius: 9
                onClicked: hud.denyConfirmation()
            }

            PillButton {
                text: qsTr("Approve")
                variant: "accent"
                horizontalPadding: 22
                buttonHeight: 28
                buttonRadius: 9
                onClicked: hud.approveConfirmation()
            }
        }
    }
}
