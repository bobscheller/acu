import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Layouts

Window {
    id: settingsWin
    title: qsTr("Antigravity Computer Use — Settings")
    width: 680
    height: 600
    minimumWidth: 560
    minimumHeight: 460
    visible: false
    color: theme.background

    Material.theme: Material.Dark
    Material.accent: theme.accent

    property int activeTab: 0
    property var draftColors: ({})
    property string draftPreset: "antigravity_dark"
    property int draftRadius: 16
    property real draftOpacity: 0.96
    property string draftGeminiKey: ""
    property string draftLiveModel: "gemini-4-live"
    property var draftEndpoints: []
    property var draftRoutes: ({})
    property string statusNote: ""

    function syncFromController() {
        const s = hud.settings || {}
        const t = s.theme || {}
        draftPreset = t.preset || "antigravity_dark"
        draftColors = Object.assign({}, t.colors || {})
        draftRadius = (t.corner_radius !== undefined) ? t.corner_radius : 16
        draftOpacity = (t.hud_opacity !== undefined) ? t.hud_opacity : 0.96

        const g = s.gemini || {}
        draftLiveModel = g.live_model || "gemini-4-live"
        draftGeminiKey = ""

        const eps = s.endpoints || []
        draftEndpoints = JSON.parse(JSON.stringify(eps))
        draftRoutes = JSON.parse(JSON.stringify(s.tier_routes || {
            "fast": {"provider": "gemini", "model": "gemini-4-hydrogen"},
            "balanced": {"provider": "gemini", "model": "gemini-4-neon"},
            "reasoning": {"provider": "gemini", "model": "gemini-4-carbon"},
            "lite": {"provider": "gemini", "model": "gemini-3.5-flash-lite"}
        }))
    }

    onVisibleChanged: {
        if (visible) {
            statusNote = ""
            syncFromController()
        }
    }

    Connections {
        target: hud
        function onSettingsChanged() {
            if (settingsWin.visible && statusNote === "Saving...") {
                statusNote = qsTr("Saved!")
            }
            syncFromController()
        }
        function onEndpointTestResultChanged() {
            const res = hud.endpointTestResult || {}
            if (res.testing) {
                statusNote = qsTr("Testing endpoint...")
            } else if (res.ok) {
                const count = (res.models || []).length
                statusNote = qsTr("Connected (%1 ms, %2 models)").arg(res.latency_ms || 0).arg(count)
            } else if (res.error) {
                statusNote = qsTr("Test failed: %1").arg(res.error)
            }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 16
        spacing: 12

        // Header + Tabs
        RowLayout {
            Layout.fillWidth: true
            spacing: 10

            Text {
                text: qsTr("acu Settings")
                color: theme.foreground
                font.pixelSize: 17
                font.bold: true
            }

            Item { Layout.fillWidth: true }

            PillButton {
                text: qsTr("Theme & Colors")
                variant: settingsWin.activeTab === 0 ? "accent" : "neutral"
                onClicked: settingsWin.activeTab = 0
            }

            PillButton {
                text: qsTr("Keys & Endpoints")
                variant: settingsWin.activeTab === 1 ? "accent" : "neutral"
                onClicked: settingsWin.activeTab = 1
            }

            PillButton {
                text: qsTr("Close")
                onClicked: hud.closeSettings()
            }
        }

        // TAB 0: THEME & COLORS
        ScrollView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: settingsWin.activeTab === 0
            clip: true

            ColumnLayout {
                width: settingsWin.width - 48
                spacing: 12

                // Presets
                Rectangle {
                    Layout.fillWidth: true
                    color: theme.surface
                    border.color: theme.border
                    border.width: 1
                    radius: Math.min(12, theme.cornerRadius)
                    implicitHeight: presetCol.implicitHeight + 20

                    ColumnLayout {
                        id: presetCol
                        anchors.fill: parent
                        anchors.margins: 10
                        spacing: 8

                        Text {
                            text: qsTr("Theme Presets")
                            color: theme.foreground
                            font.pixelSize: 12
                            font.bold: true
                        }

                        Flow {
                            Layout.fillWidth: true
                            spacing: 6

                            Repeater {
                                model: (hud.settings && hud.settings.presets) ? hud.settings.presets : []
                                delegate: PillButton {
                                    text: modelData.name || modelData.id
                                    variant: settingsWin.draftPreset === modelData.id ? "accent" : "neutral"
                                    onClicked: {
                                        settingsWin.draftPreset = modelData.id
                                        settingsWin.draftColors = Object.assign({}, modelData.colors || {})
                                        hud.saveSettings({"theme": {"preset": modelData.id, "reset_colors": true}})
                                    }
                                }
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 16

                            Text {
                                text: qsTr("Corner Radius: %1px").arg(settingsWin.draftRadius)
                                color: theme.muted
                                font.pixelSize: 11
                            }
                            Slider {
                                from: 0; to: 24; stepSize: 1
                                value: settingsWin.draftRadius
                                Layout.fillWidth: true
                                onMoved: settingsWin.draftRadius = Math.round(value)
                            }

                            Text {
                                text: qsTr("Opacity: %1%").arg(Math.round(settingsWin.draftOpacity * 100))
                                color: theme.muted
                                font.pixelSize: 11
                            }
                            Slider {
                                from: 0.5; to: 1.0; stepSize: 0.02
                                value: settingsWin.draftOpacity
                                Layout.fillWidth: true
                                onMoved: settingsWin.draftOpacity = value
                            }
                        }
                    }
                }

                // All 15 Colors
                Rectangle {
                    Layout.fillWidth: true
                    color: theme.surface
                    border.color: theme.border
                    border.width: 1
                    radius: Math.min(12, theme.cornerRadius)
                    implicitHeight: colorCol.implicitHeight + 20

                    ColumnLayout {
                        id: colorCol
                        anchors.fill: parent
                        anchors.margins: 10
                        spacing: 8

                        Text {
                            text: qsTr("Color Tokens (All 15 HUD & Control Center Colors)")
                            color: theme.foreground
                            font.pixelSize: 12
                            font.bold: true
                        }

                        GridLayout {
                            Layout.fillWidth: true
                            columns: 2
                            columnSpacing: 12
                            rowSpacing: 6

                            Repeater {
                                model: (hud.settings && hud.settings.color_keys) ? hud.settings.color_keys : []
                                delegate: RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 6

                                    Rectangle {
                                        width: 22
                                        height: 22
                                        radius: 5
                                        color: settingsWin.draftColors[modelData.key] || "#000000"
                                        border.color: theme.border
                                        border.width: 1
                                    }

                                    Text {
                                        Layout.preferredWidth: 110
                                        text: modelData.label
                                        color: theme.foreground
                                        font.pixelSize: 11
                                        elide: Text.ElideRight
                                    }

                                    Rectangle {
                                        Layout.fillWidth: true
                                        implicitHeight: 26
                                        radius: 6
                                        color: theme.inputBackground
                                        border.color: theme.border
                                        border.width: 1

                                        TextInput {
                                            anchors.fill: parent
                                            anchors.leftMargin: 8
                                            anchors.rightMargin: 8
                                            verticalAlignment: TextInput.AlignVCenter
                                            color: theme.foreground
                                            font.pixelSize: 11
                                            font.family: "monospace"
                                            text: settingsWin.draftColors[modelData.key] || ""
                                            onTextEdited: {
                                                const copy = Object.assign({}, settingsWin.draftColors)
                                                copy[modelData.key] = text.trim().toUpperCase()
                                                settingsWin.draftColors = copy
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8

                            Item { Layout.fillWidth: true }

                            PillButton {
                                text: qsTr("Reset Preset")
                                onClicked: {
                                    statusNote = "Saving..."
                                    hud.saveSettings({
                                        "theme": {
                                            "preset": settingsWin.draftPreset,
                                            "reset_colors": true
                                        }
                                    })
                                }
                            }

                            PillButton {
                                text: qsTr("Apply Theme")
                                variant: "accent"
                                onClicked: {
                                    statusNote = "Saving..."
                                    hud.saveSettings({
                                        "theme": {
                                            "preset": settingsWin.draftPreset,
                                            "colors": settingsWin.draftColors,
                                            "corner_radius": settingsWin.draftRadius,
                                            "hud_opacity": settingsWin.draftOpacity
                                        }
                                    })
                                }
                            }
                        }
                    }
                }
            }
        }

        // TAB 1: API KEYS, LOCAL/LAN ENDPOINTS & TIER ROUTING
        ScrollView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: settingsWin.activeTab === 1
            clip: true

            ColumnLayout {
                width: settingsWin.width - 48
                spacing: 12

                // Gemini API & Live Voice
                Rectangle {
                    Layout.fillWidth: true
                    color: theme.surface
                    border.color: theme.border
                    border.width: 1
                    radius: Math.min(12, theme.cornerRadius)
                    implicitHeight: gemCol.implicitHeight + 20

                    ColumnLayout {
                        id: gemCol
                        anchors.fill: parent
                        anchors.margins: 10
                        spacing: 8

                        RowLayout {
                            Layout.fillWidth: true
                            Text {
                                text: qsTr("Gemini API & Live Voice")
                                color: theme.foreground
                                font.pixelSize: 12
                                font.bold: true
                            }
                            Item { Layout.fillWidth: true }
                            Text {
                                readonly property var g: (hud.settings && hud.settings.gemini) ? hud.settings.gemini : ({})
                                text: g.has_key ? qsTr("Active (%1: %2)").arg(g.key_source || "env").arg(g.api_key_masked || "***") : qsTr("No Key")
                                color: g.has_key ? theme.success : theme.warning
                                font.pixelSize: 10
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6

                            Rectangle {
                                Layout.fillWidth: true
                                implicitHeight: 30
                                radius: 8
                                color: theme.inputBackground
                                border.color: theme.border
                                border.width: 1

                                TextInput {
                                    id: geminiKeyInput
                                    anchors.fill: parent
                                    anchors.leftMargin: 10
                                    anchors.rightMargin: 10
                                    verticalAlignment: TextInput.AlignVCenter
                                    echoMode: TextInput.Password
                                    color: theme.foreground
                                    font.pixelSize: 11
                                    text: settingsWin.draftGeminiKey
                                    onTextEdited: settingsWin.draftGeminiKey = text
                                }
                            }

                            PillButton {
                                text: qsTr("Save Key")
                                variant: "accent"
                                onClicked: {
                                    if (settingsWin.draftGeminiKey.trim().length > 0) {
                                        statusNote = "Saving..."
                                        hud.saveSettings({
                                            "gemini": {
                                                "api_key": settingsWin.draftGeminiKey.trim(),
                                                "live_model": settingsWin.draftLiveModel
                                            }
                                        })
                                        settingsWin.draftGeminiKey = ""
                                    }
                                }
                            }

                            PillButton {
                                text: qsTr("Test")
                                onClicked: hud.testEndpoint({
                                    "provider": "gemini",
                                    "api_key": settingsWin.draftGeminiKey.trim()
                                })
                            }
                        }
                    }
                }

                // OpenAI-Compatible & LAN llama.cpp Endpoints
                Rectangle {
                    Layout.fillWidth: true
                    color: theme.surface
                    border.color: theme.border
                    border.width: 1
                    radius: Math.min(12, theme.cornerRadius)
                    implicitHeight: epCol.implicitHeight + 20

                    ColumnLayout {
                        id: epCol
                        anchors.fill: parent
                        anchors.margins: 10
                        spacing: 8

                        Text {
                            text: qsTr("OpenAI-Compatible & Local/LAN Endpoints")
                            color: theme.foreground
                            font.pixelSize: 12
                            font.bold: true
                        }

                        Flow {
                            Layout.fillWidth: true
                            spacing: 6

                            PillButton {
                                text: qsTr("+ llama.cpp (LAN)")
                                onClicked: {
                                    const copy = settingsWin.draftEndpoints.slice()
                                    copy.push({
                                        "id": "llamacpp-" + Math.floor(Math.random() * 9999),
                                        "name": "llama.cpp (LAN)",
                                        "base_url": "http://127.0.0.1:8080/v1",
                                        "default_model": "",
                                        "api_key": "",
                                        "enabled": true
                                    })
                                    settingsWin.draftEndpoints = copy
                                }
                            }

                            PillButton {
                                text: qsTr("+ Ollama")
                                onClicked: {
                                    const copy = settingsWin.draftEndpoints.slice()
                                    copy.push({
                                        "id": "ollama-" + Math.floor(Math.random() * 9999),
                                        "name": "Ollama",
                                        "base_url": "http://127.0.0.1:11434/v1",
                                        "default_model": "",
                                        "api_key": "",
                                        "enabled": true
                                    })
                                    settingsWin.draftEndpoints = copy
                                }
                            }

                            PillButton {
                                text: qsTr("+ OpenAI")
                                onClicked: {
                                    const copy = settingsWin.draftEndpoints.slice()
                                    copy.push({
                                        "id": "openai-" + Math.floor(Math.random() * 9999),
                                        "name": "OpenAI",
                                        "base_url": "https://api.openai.com/v1",
                                        "default_model": "gpt-4.1",
                                        "api_key": "",
                                        "enabled": true
                                    })
                                    settingsWin.draftEndpoints = copy
                                }
                            }
                        }

                        Repeater {
                            model: settingsWin.draftEndpoints
                            delegate: Rectangle {
                                Layout.fillWidth: true
                                color: theme.surfaceAlt
                                border.color: theme.border
                                border.width: 1
                                radius: 8
                                implicitHeight: epCardCol.implicitHeight + 14

                                ColumnLayout {
                                    id: epCardCol
                                    anchors.fill: parent
                                    anchors.margins: 7
                                    spacing: 5

                                    RowLayout {
                                        Layout.fillWidth: true
                                        Text {
                                            text: modelData.name || modelData.id
                                            color: theme.foreground
                                            font.pixelSize: 11
                                            font.bold: true
                                        }
                                        Item { Layout.fillWidth: true }
                                        PillButton {
                                            text: qsTr("Test")
                                            buttonHeight: 24
                                            horizontalPadding: 10
                                            onClicked: hud.testEndpoint({
                                                "provider": "openai",
                                                "endpoint_id": modelData.id,
                                                "base_url": modelData.base_url,
                                                "api_key": modelData.api_key || ""
                                            })
                                        }
                                        PillButton {
                                            text: qsTr("Remove")
                                            variant: "danger"
                                            buttonHeight: 24
                                            horizontalPadding: 10
                                            onClicked: {
                                                const copy = settingsWin.draftEndpoints.slice()
                                                copy.splice(index, 1)
                                                settingsWin.draftEndpoints = copy
                                            }
                                        }
                                    }

                                    Text {
                                        text: modelData.base_url + (modelData.default_model ? "  (" + modelData.default_model + ")" : "")
                                        color: theme.muted
                                        font.pixelSize: 10
                                        font.family: "monospace"
                                    }
                                }
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            Item { Layout.fillWidth: true }
                            Text {
                                text: qsTr("For full endpoint editing & tier routing, also available in Antigravity Control Center → Settings.")
                                color: theme.muted
                                font.pixelSize: 10
                            }
                            PillButton {
                                text: qsTr("Save Endpoints")
                                variant: "accent"
                                onClicked: {
                                    statusNote = "Saving..."
                                    hud.saveSettings({"endpoints": settingsWin.draftEndpoints})
                                }
                            }
                        }
                    }
                }
            }
        }

        // Footer status bar
        RowLayout {
            Layout.fillWidth: true
            Text {
                Layout.fillWidth: true
                text: settingsWin.statusNote
                color: settingsWin.statusNote.indexOf("failed") >= 0 ? theme.danger : theme.muted
                font.pixelSize: 11
                elide: Text.ElideRight
            }
        }
    }
}
