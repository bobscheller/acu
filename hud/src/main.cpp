#include <QCommandLineParser>
#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QLockFile>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QStandardPaths>
#include <QUrl>

#include "hud_controller.h"
#include "ipc_client.h"
#include "overlay_helper.h"
#include "theme.h"

int main(int argc, char *argv[]) {
    QGuiApplication app(argc, argv);
    app.setApplicationName(QStringLiteral("acu"));
    app.setApplicationDisplayName(QStringLiteral("Antigravity Computer Use"));
    app.setApplicationVersion(QStringLiteral("0.1.0"));
    app.setDesktopFileName(QStringLiteral("acu"));

    QCommandLineParser parser;
    parser.addHelpOption();
    QCommandLineOption hiddenOpt(QStringLiteral("hidden"), QStringLiteral("Start with the top control pill hidden."));
    QCommandLineOption socketOpt(QStringLiteral("socket"), QStringLiteral("Path to acu-core IPC socket."), QStringLiteral("path"));
    QCommandLineOption themeOpt(QStringLiteral("theme-dir"), QStringLiteral("Omarchy current theme directory."), QStringLiteral("dir"));
    parser.addOption(hiddenOpt);
    parser.addOption(socketOpt);
    parser.addOption(themeOpt);
    parser.process(app);

    // Prevent duplicate acu-hud instances from stacking on top of each other.
#if defined(Q_OS_WIN) || defined(Q_OS_MACOS)
    const QString lockDir = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
#else
    const QString lockDir = qEnvironmentVariable("XDG_RUNTIME_DIR").isEmpty()
                                ? QStringLiteral("/tmp/acu-") + QString::number(qEnvironmentVariableIntValue("UID"))
                                : qEnvironmentVariable("XDG_RUNTIME_DIR") + QStringLiteral("/acu");
#endif
    QLockFile instanceLock(lockDir + QStringLiteral("/hud.lock"));
    const bool enforceSingleInstance =
        QGuiApplication::platformName() != QLatin1String("offscreen") &&
        parser.value(socketOpt).isEmpty();
    if (enforceSingleInstance) {
        QDir().mkpath(QFileInfo(instanceLock.fileName()).absolutePath());
        instanceLock.setStaleLockTime(0);
        if (!instanceLock.tryLock(100)) {
            return 0;
        }
    }

    QQuickStyle::setStyle(QStringLiteral("Material"));

    Theme theme(parser.value(themeOpt));
    IpcClient ipc(parser.value(socketOpt));
    HudController hud(&ipc, &theme);
    if (parser.isSet(hiddenOpt)) {
        hud.setPillVisible(false);
    }

    OverlayHelper overlayHelper;

    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty(QStringLiteral("theme"), &theme);
    engine.rootContext()->setContextProperty(QStringLiteral("hud"), &hud);
    engine.rootContext()->setContextProperty(QStringLiteral("overlayHelper"), &overlayHelper);

    engine.load(QUrl(QStringLiteral("qrc:/qml/OverlayCanvas.qml")));
    engine.load(QUrl(QStringLiteral("qrc:/qml/ControlPill.qml")));
    engine.load(QUrl(QStringLiteral("qrc:/qml/SettingsWindow.qml")));

    if (engine.rootObjects().size() < 2)
        return 1;

    auto *overlayWin = qobject_cast<QQuickWindow *>(engine.rootObjects().at(0));
    auto *pillWin = qobject_cast<QQuickWindow *>(engine.rootObjects().at(1));
    if (!overlayWin || !pillWin)
        return 1;

    OverlayHelper::configureOverlayWindow(overlayWin);
    OverlayHelper::configurePillWindow(pillWin);
    hud.registerWindows(overlayWin, pillWin);
    if (engine.rootObjects().size() >= 3) {
        if (auto *settingsWin = qobject_cast<QQuickWindow *>(engine.rootObjects().at(2))) {
            hud.registerSettingsWindow(settingsWin);
        }
    }

    overlayWin->show();
    pillWin->setVisible(hud.pillVisible());

    ipc.start();
    return app.exec();
}
