#include <QDir>
#include <QFile>
#include <QImage>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLocalServer>
#include <QLocalSocket>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickItem>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QTemporaryDir>
#include <QtTest>

#include "hud_controller.h"
#include "ipc_client.h"
#include "overlay_helper.h"
#include "theme.h"

class AcuHudTests : public QObject {
    Q_OBJECT

private slots:
    void themeReadsColorsAndReloadsOnSwap() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString themeDir = dir.path() + "/theme";
        QVERIFY(QDir().mkpath(themeDir));

        const QString colorsPath = themeDir + "/colors.toml";
        {
            QFile f(colorsPath);
            QVERIFY(f.open(QIODevice::WriteOnly));
            f.write("accent = \"#7daea3\"\nbackground = \"#282828\"\nforeground = \"#d4be98\"\n");
        }

        Theme theme(dir.path(), nullptr, false);
        QCOMPARE(theme.accent(), QString("#7daea3"));
        QCOMPARE(theme.background(), QString("#282828"));
        QCOMPARE(theme.radius(), 0);
        QCOMPARE(theme.accentForeground(), QString("#000000"));

        // Simulate atomic file replacement as Omarchy theme switch does
        QVERIFY(QFile::remove(colorsPath));
        {
            QFile f(colorsPath);
            QVERIFY(f.open(QIODevice::WriteOnly));
            f.write("accent = \"#1d2021\"\n");
        }
        QTRY_COMPARE_WITH_TIMEOUT(theme.accent(), QString("#1d2021"), 1500);
        QCOMPARE(theme.accentForeground(), QString("#ffffff"));
    }

    void hudControllerIpcCleanCaptureAndQmlOffscreen() {
        QTemporaryDir sockDir;
        QVERIFY(sockDir.isValid());
        const QString sockPath = sockDir.path() + "/test.sock";

        QLocalServer server;
        QVERIFY(server.listen(sockPath));

        QLocalSocket *serverConn = nullptr;
        QList<QJsonObject> receivedMsgs;
        connect(&server, &QLocalServer::newConnection, this, [&] {
            serverConn = server.nextPendingConnection();
            connect(serverConn, &QLocalSocket::readyRead, this, [&] {
                while (serverConn->canReadLine()) {
                    const QByteArray line = serverConn->readLine().trimmed();
                    if (!line.isEmpty())
                        receivedMsgs.append(QJsonDocument::fromJson(line).object());
                }
            });
        });

        QQuickStyle::setStyle("Material");
        Theme theme(sockDir.path(), nullptr, false);
        IpcClient ipc(sockPath);
        HudController hud(&ipc, &theme);
        OverlayHelper helper;

        QQmlApplicationEngine engine;
        engine.rootContext()->setContextProperty("theme", &theme);
        engine.rootContext()->setContextProperty("hud", &hud);
        engine.rootContext()->setContextProperty("overlayHelper", &helper);
        engine.load(QUrl("qrc:/qml/OverlayCanvas.qml"));
        engine.load(QUrl("qrc:/qml/ControlPill.qml"));
        engine.load(QUrl("qrc:/qml/SettingsWindow.qml"));
        QCOMPARE(engine.rootObjects().size(), 3);

        auto *overlayWin = qobject_cast<QQuickWindow *>(engine.rootObjects().at(0));
        auto *pillWin = qobject_cast<QQuickWindow *>(engine.rootObjects().at(1));
        auto *settingsWin = qobject_cast<QQuickWindow *>(engine.rootObjects().at(2));
        QVERIFY(overlayWin != nullptr);
        QVERIFY(pillWin != nullptr);
        QVERIFY(settingsWin != nullptr);

        OverlayHelper::configureOverlayWindow(overlayWin);
        OverlayHelper::configurePillWindow(pillWin);
        hud.registerWindows(overlayWin, pillWin);
        hud.registerSettingsWindow(settingsWin);
        overlayWin->show();
        pillWin->show();

        ipc.start();
        QTRY_VERIFY_WITH_TIMEOUT(serverConn != nullptr, 1500);
        QTRY_VERIFY_WITH_TIMEOUT(!receivedMsgs.isEmpty(), 1500);
        QCOMPARE(receivedMsgs.first().value("method").toString(), QString("core.registerHud"));

        auto sendToHud = [&](const QJsonObject &obj) {
            serverConn->write(QJsonDocument(obj).toJson(QJsonDocument::Compact) + '\n');
            serverConn->flush();
        };

        // Render all 5 annotation types + cursor + confirmation card
        QJsonArray anns{
            QJsonObject{{"kind", "highlight_box"}, {"x", 250}, {"y", 300}, {"width", 180}, {"height", 70}, {"label", "Target"}},
            QJsonObject{{"kind", "arrow"}, {"x", 150}, {"y", 200}, {"to_x", 250}, {"to_y", 300}, {"label", "Click here"}},
            QJsonObject{{"kind", "callout"}, {"x", 600}, {"y", 300}, {"label", "Callout text"}},
            QJsonObject{{"kind", "pulse_ring"}, {"x", 500}, {"y", 500}, {"width", 80}, {"height", 80}},
            QJsonObject{{"kind", "step_badge"}, {"x", 700}, {"y", 400}, {"label", "Step one"}},
        };
        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.setAnnotations"},
            {"params", QJsonObject{{"annotations", anns}, {"clear_existing", true}, {"ttl_ms", 10000}}},
        });
        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.moveAgentCursor"},
            {"params", QJsonObject{{"norm_x", 450}, {"norm_y", 520}, {"intent", "Clicking button"}}},
        });
        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.showClickRipple"},
            {"params", QJsonObject{{"norm_x", 450}, {"norm_y", 520}}},
        });
        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.requestConfirmation"},
            {"params", QJsonObject{
                {"request_id", "req-42"},
                {"action", "click"},
                {"intent", "Send email"},
                {"reason", "External email"},
                {"category", "confirmation"}
            }},
        });

        QTRY_COMPARE_WITH_TIMEOUT(hud.annotations().size(), 5, 1500);
        QCOMPARE(hud.annotations().last().toMap().value("stepIndex").toInt(), 1);
        QTRY_VERIFY_WITH_TIMEOUT(hud.cursorVisible(), 1500);
        QTRY_VERIFY_WITH_TIMEOUT(hud.hasConfirmation(), 1500);

        auto *cursorItem = overlayWin->findChild<QQuickItem *>("agentPointerContainer");
        QVERIFY(cursorItem != nullptr);
        QTRY_VERIFY_WITH_TIMEOUT(
            qAbs(cursorItem->x() - (0.45 * overlayWin->width())) < 2.0 &&
            qAbs(cursorItem->y() - (0.52 * overlayWin->height())) < 2.0,
            1500
        );

        // Grab offscreen rendered frames to prove QML renders cleanly
        QTest::qWait(40);
        const QImage overlayImg = overlayWin->grabWindow();
        const QImage pillImg = pillWin->grabWindow();
        QVERIFY(!overlayImg.isNull() && overlayImg.width() > 0 && overlayImg.height() > 0);
        QVERIFY(!pillImg.isNull() && pillImg.width() > 0 && pillImg.height() > 0);

        // Verify clean capture handshake
        receivedMsgs.clear();
        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"id", "srv-99"},
            {"method", "hud.prepareCleanCapture"},
            {"params", QJsonObject{}},
        });
        QTRY_VERIFY_WITH_TIMEOUT(!receivedMsgs.isEmpty(), 1500);
        QVERIFY(hud.cleanCaptureActive());
        QCOMPARE(receivedMsgs.last().value("id").toString(), QString("srv-99"));
        QCOMPARE(receivedMsgs.last().value("result").toObject().value("clean").toBool(), true);

        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.restoreAfterCapture"},
            {"params", QJsonObject{}},
        });
        QTRY_VERIFY_WITH_TIMEOUT(!hud.cleanCaptureActive(), 1500);

        // Verify submitPrompt sends core.submitPrompt
        receivedMsgs.clear();
        hud.submitPrompt("Open calculator");
        QTRY_VERIFY_WITH_TIMEOUT(!receivedMsgs.isEmpty(), 1500);
        QCOMPARE(receivedMsgs.last().value("method").toString(), QString("core.submitPrompt"));
        QCOMPARE(receivedMsgs.last().value("params").toObject().value("goal").toString(), QString("Open calculator"));

        // Verify Milestone 3 Live Voice & Transcript state + QML controls
        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.setLiveState"},
            {"params", QJsonObject{
                {"live_active", true},
                {"mic_muted", false},
                {"mic_level", 0.65},
                {"live_status", "listening"},
                {"user_transcript", "Open terminal"},
                {"agent_transcript", "Opening terminal now."},
                {"privacy_blackout", true}
            }},
        });
        QTRY_VERIFY_WITH_TIMEOUT(hud.liveActive(), 1500);
        QVERIFY(!hud.micMuted());
        QCOMPARE(hud.liveStatus(), QString("listening"));
        QCOMPARE(hud.userTranscript(), QString("Open terminal"));
        QCOMPARE(hud.agentTranscript(), QString("Opening terminal now."));
        QVERIFY(hud.privacyBlackout());

        auto *micBtn = pillWin->findChild<QQuickItem *>("liveMicButton");
        auto *transcriptRow = pillWin->findChild<QQuickItem *>("liveTranscriptRow");
        QVERIFY(micBtn != nullptr);
        QVERIFY(transcriptRow != nullptr);
        QVERIFY(micBtn->isVisible());
        QVERIFY(transcriptRow->isVisible());

        QTest::qWait(30);
        const QImage livePillImg = pillWin->grabWindow();
        QVERIFY(!livePillImg.isNull() && livePillImg.width() >= 720);

        receivedMsgs.clear();
        hud.toggleMic();
        QTRY_VERIFY_WITH_TIMEOUT(!receivedMsgs.isEmpty(), 1500);
        QCOMPARE(receivedMsgs.last().value("method").toString(), QString("core.toggleMic"));

        // Verify Settings gear button and live theme update via hud.setSettings
        auto *settingsBtn = pillWin->findChild<QQuickItem *>("settingsButton");
        QVERIFY(settingsBtn != nullptr);
        QVERIFY(settingsBtn->isVisible());

        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.setSettings"},
            {"params", QJsonObject{
                {"settings", QJsonObject{
                    {"theme", QJsonObject{
                        {"preset", "tokyo_night"},
                        {"corner_radius", 12},
                        {"hud_opacity", 0.92},
                        {"colors", QJsonObject{
                            {"background", "#1A1B26"},
                            {"surface", "#24283B"},
                            {"accent", "#7AA2F7"},
                            {"cursor", "#7DCFFF"}
                        }}
                    }}
                }}
            }},
        });
        QTRY_COMPARE_WITH_TIMEOUT(theme.presetId(), QString("tokyo_night"), 1500);
        QCOMPARE(theme.accent(), QString("#7AA2F7"));
        QCOMPARE(theme.cursor(), QString("#7DCFFF"));
        QCOMPARE(theme.cornerRadius(), 12);

        // Verify minimize button, edge-docked pill, drag-to-move, edge snapping, and auto-expand
        auto *minBtn = pillWin->findChild<QQuickItem *>("minimizeButton");
        auto *edgePill = pillWin->findChild<QQuickItem *>("minimizedEdgePill");
        auto *hudTooltip = overlayWin->findChild<QQuickItem *>("hudTooltip");
        QVERIFY(minBtn != nullptr);
        QVERIFY(edgePill != nullptr);
        QVERIFY(hudTooltip != nullptr);
        QVERIFY(minBtn->isVisible());
        QVERIFY(!edgePill->isVisible());
        QVERIFY(!hudTooltip->isVisible());

        // Tooltip renders click-through inside overlayWin below the hovered button
        hud.showTooltip("Minimize to edge pill", 690, 56);
        QTRY_VERIFY_WITH_TIMEOUT(hudTooltip->isVisible(), 1500);
        QVERIFY(hud.tooltipY() >= hud.openY() + 56);
        hud.hideTooltip();
        QVERIFY(!hudTooltip->isVisible());

        // Dragging the open HUD updates openX/openY
        const int startOpenX = hud.openX();
        const int startOpenY = hud.openY();
        hud.beginDrag(100, 16);
        hud.updateDrag(130, 76);
        QVERIFY(hud.endDrag());
        QVERIFY(hud.openX() != startOpenX || hud.openY() != startOpenY);

        // Minimize collapses into slim 84x12 top-edge pill and clears any pending tooltip
        hud.showTooltip("Minimize to edge pill", 690, 56);
        hud.setMinimized(true);
        QVERIFY(hud.minimized());
        QVERIFY(hud.tooltipText().isEmpty());
        QVERIFY(!hudTooltip->isVisible());
        QTRY_VERIFY_WITH_TIMEOUT(edgePill->isVisible(), 1500);
        QCOMPARE(pillWin->width(), 84);
        QCOMPARE(pillWin->height(), 12);
        QTest::qWait(20);
        const QImage minImg = pillWin->grabWindow();
        QVERIFY(!minImg.isNull() && minImg.width() == 84 && minImg.height() == 12);

        // Drag minimized pill to right edge -> vertical 12x84 pill
        const QRect scr = QGuiApplication::primaryScreen()->geometry();
        hud.beginDrag(42, 6);
        hud.updateDrag(scr.width() - hud.edgeOffset() - 4, scr.height() / 2);
        QVERIFY(hud.endDrag());
        QCOMPARE(hud.dockEdge(), QString("right"));
        QCOMPARE(pillWin->width(), 12);
        QCOMPARE(pillWin->height(), 84);

        // Drag minimized pill to bottom edge -> horizontal 84x12 pill
        hud.beginDrag(6, 42);
        hud.updateDrag(-(scr.width() / 2), scr.height() - hud.edgeOffset() - 4);
        QVERIFY(hud.endDrag());
        QCOMPARE(hud.dockEdge(), QString("bottom"));
        QCOMPARE(pillWin->width(), 84);
        QCOMPARE(pillWin->height(), 12);

        // Incoming safety confirmation auto-expands a minimized HUD
        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.requestConfirmation"},
            {"params", QJsonObject{
                {"request_id", "req-expand"},
                {"action", "click"},
                {"intent", "Delete file"},
                {"reason", "Destructive action"},
                {"category", "confirmation"}
            }},
        });
        QTRY_VERIFY_WITH_TIMEOUT(!hud.minimized(), 1500);
        QCOMPARE(pillWin->width(), 720);

        // Regression test: HUD ticker bug — IDLE + summary clears intentText so statusText surfaces
        hud.submitPrompt("Where is Export?");
        QCOMPARE(hud.intentText(), QString("Where is Export?"));
        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.setState"},
            {"params", QJsonObject{
                {"state", "IDLE"},
                {"summary", "Export is inside the File menu."}
            }},
        });
        QTRY_COMPARE_WITH_TIMEOUT(hud.statusText(), QString("Export is inside the File menu."), 1500);
        QCOMPARE(hud.intentText(), QString(""));

        // Verify Floating Guide Answer Banner, Next Step, Auto toggle, and Dismiss
        auto *guideBanner = pillWin->findChild<QQuickItem *>("guideBanner");
        auto *guideNextBtn = pillWin->findChild<QQuickItem *>("guideNextButton");
        auto *guideAutoBtn = pillWin->findChild<QQuickItem *>("guideAutoButton");
        auto *guideDismissBtn = pillWin->findChild<QQuickItem *>("guideDismissButton");
        QVERIFY(guideBanner != nullptr);
        QVERIFY(guideNextBtn != nullptr);
        QVERIFY(guideAutoBtn != nullptr);
        QVERIFY(guideDismissBtn != nullptr);
        QVERIFY(!guideBanner->isVisible());

        sendToHud(QJsonObject{
            {"jsonrpc", "2.0"},
            {"method", "hud.setGuideState"},
            {"params", QJsonObject{
                {"active", true},
                {"goal", "Change font size"},
                {"step", 1},
                {"summary", "Click Settings in the top-right corner."},
                {"done", false},
                {"auto_advance", false}
            }},
        });
        QTRY_VERIFY_WITH_TIMEOUT(hud.guideActive(), 1500);
        QCOMPARE(hud.guideStep(), 1);
        QVERIFY(!hud.guideDone());
        QVERIFY(guideBanner->isVisible());
        QVERIFY(guideNextBtn->isVisible());

        receivedMsgs.clear();
        hud.guideNextStep();
        QTRY_VERIFY_WITH_TIMEOUT(!receivedMsgs.isEmpty(), 1500);
        QCOMPARE(receivedMsgs.last().value("method").toString(), QString("core.guideNextStep"));

        receivedMsgs.clear();
        hud.toggleGuideAutoAdvance();
        QTRY_VERIFY_WITH_TIMEOUT(!receivedMsgs.isEmpty(), 1500);
        QCOMPARE(receivedMsgs.last().value("method").toString(), QString("core.setGuideAutoAdvance"));
        QCOMPARE(receivedMsgs.last().value("params").toObject().value("enabled").toBool(), true);
        QVERIFY(hud.guideAutoAdvance());

        receivedMsgs.clear();
        hud.dismissGuide();
        QVERIFY(!hud.guideActive());
        QVERIFY(!guideBanner->isVisible());
        QTRY_VERIFY_WITH_TIMEOUT(!receivedMsgs.isEmpty(), 1500);
        QCOMPARE(receivedMsgs.last().value("method").toString(), QString("core.clearAnnotations"));

        ipc.stop();
    }
};

QTEST_MAIN(AcuHudTests)
#include "acu_hud_tests.moc"
