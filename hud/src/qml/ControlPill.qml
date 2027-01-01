import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Layouts

Window {
    id: pillWindow
    readonly property bool isHorizontalEdge: hud.dockEdge === "top" || hud.dockEdge === "bottom"
    readonly property int openHeight: Math.max(56, mainColumn.implicitHeight + 18)

    width: hud.minimized ? (isHorizontalEdge ? 84 : 12) : 720
    height: hud.minimized ? (isHorizontalEdge ? 12 : 84) : openHeight
    visible: false
    color: "transparent"

    Material.theme: Material.Dark
    Material.accent: theme.accent

    Connections {
        target: hud
        function onPillVisibleChanged() {
            pillWindow.visible = hud.pillVisible
        }
    }

    Shortcut {
        sequence: "Escape"
        context: Qt.ApplicationShortcut
        onActivated: hud.escapePressed()
    }

    // Antigravity-styled rounded dark open HUD dialog
    Rectangle {
        id: pillFrame
        anchors.fill: parent
        visible: !hud.cleanCaptureActive && !hud.minimized
        opacity: (hud.cleanCaptureActive || hud.minimized) ? 0.0 : 1.0
        color: {
            const bg = Qt.color(theme.background)
            return Qt.rgba(bg.r, bg.g, bg.b, theme.hudOpacity)
        }
        radius: theme.cornerRadius
        border.width: 1
        border.color: {
            if (hud.hasConfirmation || hud.privacyBlackout) return theme.warning
            if (hud.state === "PAUSED_BY_USER") return theme.danger
            if (hud.state === "ACTUATING") return theme.accent
            if (hud.liveActive && !hud.micMuted && (hud.liveStatus === "speaking" || hud.micLevel > 0.08))
                return theme.accent
            if (hud.dragging) return theme.borderHover
            return theme.border
        }

        Behavior on border.color { ColorAnimation { duration: 140 } }

        // Background drag surface underneath interactive controls
        MouseArea {
            id: openDragArea
            objectName: "openDragArea"
            anchors.fill: parent
            cursorShape: hud.dragging ? Qt.ClosedHandCursor : Qt.OpenHandCursor
            onPressed: (mouse) => hud.beginDrag(mouse.x, mouse.y)
            onPositionChanged: (mouse) => {
                if (pressed) hud.updateDrag(mouse.x, mouse.y)
            }
            onReleased: hud.endDrag()
        }

        ColumnLayout {
            id: mainColumn
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.leftMargin: 10
            anchors.rightMargin: 10
            anchors.topMargin: 9
            anchors.bottomMargin: 9
            spacing: 7

            onImplicitHeightChanged: {
                hud.updateOpenHeight(Math.max(56, implicitHeight + 18))
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 7

                // Subtle 6-dot drag grip
                Item {
                    id: dragGrip
                    objectName: "hudDragHandle"
                    Layout.preferredWidth: 10
                    Layout.preferredHeight: 22

                    Grid {
                        anchors.centerIn: parent
                        columns: 2
                        spacing: 2.5

                        Repeater {
                            model: 6
                            Rectangle {
                                width: 2.5
                                height: 2.5
                                radius: 1.25
                                color: (openDragArea.containsMouse || gripArea.containsMouse || hud.dragging)
                                    ? theme.foreground : theme.muted
                                Behavior on color { ColorAnimation { duration: 120 } }
                            }
                        }
                    }

                    MouseArea {
                        id: gripArea
                        anchors.fill: parent
                        anchors.margins: -4
                        hoverEnabled: true
                        cursorShape: hud.dragging ? Qt.ClosedHandCursor : Qt.OpenHandCursor
                        onPressed: (mouse) => {
                            const pt = mapToItem(pillFrame, mouse.x, mouse.y)
                            hud.beginDrag(pt.x, pt.y)
                        }
                        onPositionChanged: (mouse) => {
                            if (pressed) {
                                const pt = mapToItem(pillFrame, mouse.x, mouse.y)
                                hud.updateDrag(pt.x, pt.y)
                            }
                        }
                        onReleased: hud.endDrag()
                    }
                }

                // Status LED
                Rectangle {
                    width: 8
                    height: 8
                    radius: 4
                    color: {
                        if (!hud.connected) return theme.muted
                        if (hud.state === "ACTUATING") return theme.accent
                        if (hud.state === "PAUSED_BY_USER") return theme.danger
                        if (hud.state === "AWAITING_CONFIRMATION") return theme.warning
                        return theme.success
                    }
                }

                // Execute / Guide mode pill
                PillButton {
                    text: hud.mode === "guide" ? qsTr("GUIDE") : qsTr("EXEC")
                    variant: hud.mode === "guide" ? "warning" : "accent"
                    horizontalPadding: 18
                    onClicked: hud.toggleMode()
                }

                // Live Voice Mic / Mute rounded pill (with live RMS waveform bars)
                Rectangle {
                    objectName: "liveMicButton"
                    implicitWidth: micRow.implicitWidth + 18
                    implicitHeight: 30
                    radius: Math.min(10, theme.cornerRadius)
                    color: {
                        if (!hud.liveActive) return micArea.containsMouse ? theme.surfaceHover : theme.surfaceAlt
                        if (hud.micMuted) {
                            const w = Qt.color(theme.warning)
                            return Qt.rgba(w.r, w.g, w.b, micArea.containsMouse ? 0.24 : 0.14)
                        }
                        const s = Qt.color(theme.success)
                        return Qt.rgba(s.r, s.g, s.b, micArea.containsMouse ? 0.24 : 0.14)
                    }
                    border.width: 1
                    border.color: {
                        if (!hud.liveActive) return micArea.containsMouse ? theme.borderHover : theme.border
                        if (hud.micMuted) return theme.warning
                        return hud.micLevel > 0.06 ? theme.accent : theme.success
                    }

                    Behavior on color { ColorAnimation { duration: 110 } }
                    Behavior on border.color { ColorAnimation { duration: 110 } }

                    RowLayout {
                        id: micRow
                        anchors.centerIn: parent
                        spacing: 5

                        Text {
                            text: {
                                if (!hud.liveActive) return qsTr("Voice")
                                if (hud.micMuted) return qsTr("Muted")
                                return qsTr("Mic")
                            }
                            color: {
                                if (!hud.liveActive) return theme.foreground
                                if (hud.micMuted) return theme.warning
                                return theme.success
                            }
                            font.pixelSize: 11
                            font.bold: hud.liveActive
                        }

                        Row {
                            visible: hud.liveActive && !hud.micMuted
                            spacing: 2
                            Layout.alignment: Qt.AlignVCenter

                            Repeater {
                                model: [0.55, 1.0, 0.7]
                                Rectangle {
                                    width: 2.5
                                    height: Math.max(4, Math.round(14 * Math.min(1.0, 0.2 + hud.micLevel * modelData * 1.4)))
                                    radius: 1.25
                                    anchors.verticalCenter: parent ? parent.verticalCenter : undefined
                                    color: theme.accent
                                }
                            }
                        }
                    }

                    MouseArea {
                        id: micArea
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: hud.toggleMic()
                    }
                }

                // End Live session rounded pill
                PillButton {
                    objectName: "endLiveButton"
                    visible: hud.liveActive
                    text: qsTr("End")
                    onClicked: hud.toggleLive()
                }

                // Privacy Blackout Badge
                Rectangle {
                    objectName: "privacyBlackoutBadge"
                    visible: hud.privacyBlackout
                    implicitWidth: privLabel.implicitWidth + 14
                    implicitHeight: 26
                    radius: 8
                    color: "#33F59E0B"
                    border.width: 1
                    border.color: "#F59E0B"

                    Text {
                        id: privLabel
                        anchors.centerIn: parent
                        text: qsTr("PRIVACY")
                        color: "#FBBF24"
                        font.pixelSize: 10
                        font.bold: true
                    }
                }

                // Prompt input styled like Antigravity's rounded dark dialog input
                Rectangle {
                    id: promptContainer
                    Layout.fillWidth: true
                    implicitHeight: 34
                    color: theme.inputBackground
                    radius: Math.min(10, theme.cornerRadius)
                    border.width: 1
                    border.color: promptField.activeFocus ? theme.accent : theme.border

                    Behavior on border.color { ColorAnimation { duration: 120 } }

                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.IBeamCursor
                        onPressed: {
                            promptField.forceActiveFocus()
                            hud.requestInputFocus()
                        }
                    }

                    Text {
                        id: promptPlaceholder
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        text: {
                            if (hud.liveActive) {
                                return hud.micMuted
                                    ? qsTr("Mic muted — type to chat with Gemini Live...")
                                    : qsTr("Listening live — speak or type to steer...")
                            }
                            return hud.mode === "guide"
                                ? qsTr("Ask where or how to do something on screen...")
                                : qsTr("Tell Antigravity what to do on your desktop...")
                        }
                        color: theme.muted
                        font.pixelSize: 13
                        elide: Text.ElideRight
                        opacity: (promptField.activeFocus || promptField.length > 0) ? 0.0 : 1.0

                        Behavior on opacity { NumberAnimation { duration: 140 } }
                    }

                    TextInput {
                        id: promptField
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        verticalAlignment: TextInput.AlignVCenter
                        color: theme.foreground
                        selectionColor: theme.accent
                        selectedTextColor: theme.accentForeground
                        font.pixelSize: 13
                        selectByMouse: true
                        clip: true
                        onActiveFocusChanged: {
                            if (activeFocus) {
                                hud.requestInputFocus()
                            }
                        }
                        onAccepted: {
                            if (text.trim().length > 0) {
                                hud.submitPrompt(text)
                                text = ""
                            }
                        }
                    }
                }

                // Model tier rounded pill
                PillButton {
                    text: hud.modelTier.toUpperCase()
                    bold: true
                    pixelSize: 10
                    onClicked: hud.cycleModelTier()
                }

                // Clear annotations rounded pill
                PillButton {
                    visible: hud.annotations.length > 0
                    text: qsTr("Clear")
                    onClicked: hud.clearAnnotations()
                }

                // Emergency Stop rounded pill
                PillButton {
                    visible: hud.state === "ACTUATING" || hud.state === "GUIDING" || hud.state === "AWAITING_CONFIRMATION"
                    text: qsTr("Stop")
                    variant: "danger"
                    horizontalPadding: 18
                    onClicked: hud.emergencyStop()
                }

                // Settings gear icon button
                Rectangle {
                    id: settingsButton
                    objectName: "settingsButton"
                    implicitWidth: 28
                    implicitHeight: 28
                    radius: Math.min(10, theme.cornerRadius)
                    color: settingsArea.containsMouse ? theme.surfaceHover : "transparent"
                    border.width: settingsArea.containsMouse ? 1 : 0
                    border.color: theme.borderHover

                    Behavior on color { ColorAnimation { duration: 100 } }

                    Text {
                        anchors.centerIn: parent
                        text: "\u2699"
                        font.pixelSize: 15
                        color: settingsArea.containsMouse ? theme.foreground : theme.muted
                    }

                    MouseArea {
                        id: settingsArea
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onEntered: {
                            const pt = settingsButton.mapToItem(
                                pillFrame,
                                settingsButton.width / 2,
                                settingsButton.height
                            )
                            hud.showTooltip(qsTr("Settings (Themes & Endpoints)"), pt.x, pt.y + 8)
                        }
                        onExited: hud.hideTooltip()
                        onClicked: {
                            hud.hideTooltip()
                            hud.openSettings()
                        }
                    }
                }

                // Minimize-to-edge-pill icon button
                Rectangle {
                    id: minimizeButton
                    objectName: "minimizeButton"
                    implicitWidth: 28
                    implicitHeight: 28
                    radius: Math.min(10, theme.cornerRadius)
                    color: minArea.containsMouse ? theme.surfaceHover : "transparent"
                    border.width: minArea.containsMouse ? 1 : 0
                    border.color: theme.borderHover

                    Behavior on color { ColorAnimation { duration: 100 } }

                    Rectangle {
                        width: 12
                        height: 2
                        radius: 1
                        anchors.horizontalCenter: parent.horizontalCenter
                        anchors.bottom: parent.bottom
                        anchors.bottomMargin: 9
                        color: minArea.containsMouse ? theme.foreground : theme.muted
                    }

                    MouseArea {
                        id: minArea
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onEntered: {
                            const pt = minimizeButton.mapToItem(
                                pillFrame,
                                minimizeButton.width / 2,
                                minimizeButton.height
                            )
                            hud.showTooltip(qsTr("Minimize to edge pill"), pt.x, pt.y + 8)
                        }
                        onExited: hud.hideTooltip()
                        onClicked: {
                            hud.hideTooltip()
                            hud.setMinimized(true)
                        }
                    }
                }
            }

            // Floating Guide Mode Answer Banner
            Rectangle {
                id: guideBanner
                objectName: "guideBanner"
                Layout.fillWidth: true
                visible: hud.guideActive && hud.guideSummary.length > 0
                implicitHeight: guideBannerCol.implicitHeight + 16
                radius: Math.min(10, theme.cornerRadius)
                color: theme.surfaceAlt
                border.width: 1
                border.color: hud.guideDone ? theme.success : theme.warning

                Rectangle {
                    width: 3
                    anchors.left: parent.left
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    anchors.topMargin: 6
                    anchors.bottomMargin: 6
                    anchors.leftMargin: 3
                    radius: 1.5
                    color: hud.guideDone ? theme.success : theme.warning
                }

                ColumnLayout {
                    id: guideBannerCol
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.leftMargin: 13
                    anchors.rightMargin: 10
                    anchors.topMargin: 8
                    spacing: 6

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 6

                        Text {
                            text: hud.guideDone
                                ? qsTr("GUIDE \u00B7 COMPLETE")
                                : qsTr("GUIDE \u00B7 STEP %1").arg(hud.guideStep)
                            color: hud.guideDone ? theme.success : theme.warning
                            font.pixelSize: 10
                            font.bold: true
                        }

                        Item { Layout.fillWidth: true }

                        PillButton {
                            objectName: "guideAutoButton"
                            text: hud.guideAutoAdvance ? qsTr("Auto: On") : qsTr("Auto")
                            variant: hud.guideAutoAdvance ? "accent" : "default"
                            pixelSize: 10
                            horizontalPadding: 10
                            onClicked: hud.toggleGuideAutoAdvance()
                        }

                        PillButton {
                            objectName: "guideNextButton"
                            visible: !hud.guideDone
                            text: qsTr("Next Step")
                            variant: "warning"
                            pixelSize: 10
                            horizontalPadding: 12
                            onClicked: hud.guideNextStep()
                        }

                        PillButton {
                            objectName: "guideDismissButton"
                            text: qsTr("Done")
                            pixelSize: 10
                            horizontalPadding: 10
                            onClicked: hud.dismissGuide()
                        }
                    }

                    Text {
                        id: guideSummaryText
                        objectName: "guideSummaryText"
                        Layout.fillWidth: true
                        text: hud.guideSummary
                        color: theme.foreground
                        font.pixelSize: 12
                        wrapMode: Text.WordWrap
                    }
                }
            }

            // Live intent / status / fallback ticker
            RowLayout {
                Layout.fillWidth: true
                visible: (!guideBanner.visible || hud.fallbackNotice.length > 0 || hud.state === "PAUSED_BY_USER")
                    && (hud.intentText.length > 0 || hud.statusText.length > 0 || hud.fallbackNotice.length > 0)
                spacing: 8
                Layout.leftMargin: 4
                Layout.rightMargin: 4

                Text {
                    Layout.fillWidth: true
                    text: hud.intentText.length > 0 ? hud.intentText : hud.statusText
                    color: hud.state === "PAUSED_BY_USER" ? theme.danger : theme.foreground
                    font.pixelSize: 11
                    elide: Text.ElideRight
                }

                Text {
                    visible: hud.fallbackNotice.length > 0
                    text: hud.fallbackNotice
                    color: theme.warning
                    font.pixelSize: 10
                    elide: Text.ElideRight
                }

                Text {
                    text: hud.state
                    color: theme.muted
                    font.pixelSize: 10
                    font.bold: true
                }
            }

            // Live voice transcript ticker
            ColumnLayout {
                objectName: "liveTranscriptRow"
                Layout.fillWidth: true
                Layout.leftMargin: 4
                Layout.rightMargin: 4
                visible: hud.liveActive && (hud.userTranscript.length > 0 || hud.agentTranscript.length > 0)
                spacing: 2

                Text {
                    Layout.fillWidth: true
                    visible: hud.userTranscript.length > 0
                    text: qsTr("You: %1").arg(hud.userTranscript)
                    color: theme.muted
                    font.pixelSize: 11
                    elide: Text.ElideRight
                }

                Text {
                    Layout.fillWidth: true
                    visible: hud.agentTranscript.length > 0
                    text: qsTr("Gemini: %1").arg(hud.agentTranscript)
                    color: theme.foreground
                    font.pixelSize: 11
                    elide: Text.ElideRight
                }
            }

            ConfirmationCard {
                Layout.fillWidth: true
            }
        }
    }

    // Ultra-slim edge-docked minimized pill (click to open, drag to move along any edge)
    Item {
        id: minimizedHandle
        objectName: "minimizedEdgePill"
        anchors.fill: parent
        visible: !hud.cleanCaptureActive && hud.minimized

        Rectangle {
            id: edgeBar
            readonly property bool horizontal: hud.dockEdge === "top" || hud.dockEdge === "bottom"
            readonly property bool activeVisual: edgeArea.containsMouse || hud.dragging

            width: horizontal ? (activeVisual ? 80 : 72) : (activeVisual ? 8 : 5)
            height: horizontal ? (activeVisual ? 8 : 5) : (activeVisual ? 80 : 72)
            radius: 4
            color: activeVisual ? theme.surfaceHover : theme.surface
            border.width: 1
            border.color: {
                if (hud.hasConfirmation || hud.privacyBlackout) return theme.warning
                if (hud.state === "PAUSED_BY_USER") return theme.danger
                if (activeVisual || hud.state === "ACTUATING" || (hud.liveActive && !hud.micMuted))
                    return theme.accent
                return theme.borderHover
            }

            anchors.horizontalCenter: horizontal ? parent.horizontalCenter : undefined
            anchors.verticalCenter: !horizontal ? parent.verticalCenter : undefined
            anchors.top: hud.dockEdge === "top" ? parent.top : undefined
            anchors.bottom: hud.dockEdge === "bottom" ? parent.bottom : undefined
            anchors.left: hud.dockEdge === "left" ? parent.left : undefined
            anchors.right: hud.dockEdge === "right" ? parent.right : undefined

            anchors.topMargin: hud.dockEdge === "top" ? 1 : 0
            anchors.bottomMargin: hud.dockEdge === "bottom" ? 1 : 0
            anchors.leftMargin: hud.dockEdge === "left" ? 1 : 0
            anchors.rightMargin: hud.dockEdge === "right" ? 1 : 0

            Behavior on width { NumberAnimation { duration: 110; easing.type: Easing.OutCubic } }
            Behavior on height { NumberAnimation { duration: 110; easing.type: Easing.OutCubic } }
            Behavior on border.color { ColorAnimation { duration: 120 } }

            Rectangle {
                anchors.centerIn: parent
                width: edgeBar.horizontal ? 24 : 2
                height: edgeBar.horizontal ? 2 : 24
                radius: 1
                color: {
                    if (hud.hasConfirmation || hud.privacyBlackout) return theme.warning
                    if (hud.state === "PAUSED_BY_USER") return theme.danger
                    if (hud.state === "ACTUATING" || (hud.liveActive && !hud.micMuted)) return theme.accent
                    if (edgeArea.containsMouse) return theme.accent
                    return theme.muted
                }
            }
        }

        MouseArea {
            id: edgeArea
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: hud.dragging ? Qt.ClosedHandCursor : Qt.PointingHandCursor
            onPressed: (mouse) => hud.beginDrag(mouse.x, mouse.y)
            onPositionChanged: (mouse) => {
                if (pressed) hud.updateDrag(mouse.x, mouse.y)
            }
            onReleased: {
                if (!hud.endDrag()) {
                    hud.setMinimized(false)
                }
            }
        }
    }
}
