#include "overlay_helper.h"

#include <QGuiApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLocalSocket>
#include <QMargins>
#include <QSize>

#ifdef ACU_HAS_LAYERSHELLQT
#include <LayerShellQt/Window>
#endif

#ifdef Q_OS_MACOS
extern "C" void acuConfigureMacOSWindow(QWindow *window, bool clickThrough, bool focusable);
#endif

#ifdef Q_OS_WIN
#include <windows.h>
#ifndef WDA_EXCLUDEFROMCAPTURE
#define WDA_EXCLUDEFROMCAPTURE 0x00000011
#endif
#endif

OverlayHelper::OverlayHelper(QObject *parent) : QObject(parent) {}

void OverlayHelper::configureOverlayWindow(QQuickWindow *window) {
    if (!window)
        return;

    if (window->isVisible())
        window->close();

    window->setColor(Qt::transparent);
    window->setFlags(
        Qt::Window | Qt::FramelessWindowHint | Qt::WindowStaysOnTopHint |
        Qt::WindowTransparentForInput | Qt::WindowDoesNotAcceptFocus
    );

#ifdef ACU_HAS_LAYERSHELLQT
    if (QGuiApplication::platformName() == QLatin1String("wayland")) {
        auto *ls = LayerShellQt::Window::get(window);
        if (ls) {
            ls->setLayer(LayerShellQt::Window::LayerOverlay);
            ls->setAnchors(
                LayerShellQt::Window::Anchors(LayerShellQt::Window::AnchorTop) |
                LayerShellQt::Window::AnchorBottom |
                LayerShellQt::Window::AnchorLeft |
                LayerShellQt::Window::AnchorRight
            );
            ls->setExclusiveZone(-1);
            ls->setKeyboardInteractivity(LayerShellQt::Window::KeyboardInteractivityNone);
            ls->setActivateOnShow(false);
            ls->setWantsToBeOnActiveScreen(true);
            ls->setScope(QStringLiteral("acu-overlay"));
        }
    }
#endif
#ifdef Q_OS_MACOS
    acuConfigureMacOSWindow(window, true, false);
#endif
#ifdef Q_OS_WIN
    HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (hwnd) {
        LONG_PTR ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            ex | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW
        );
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    }
#endif
}

void OverlayHelper::configurePillWindow(QQuickWindow *window) {
    if (!window)
        return;

    if (window->isVisible())
        window->close();

    window->setColor(Qt::transparent);
    window->setFlags(Qt::Window | Qt::FramelessWindowHint | Qt::WindowStaysOnTopHint);

#ifdef ACU_HAS_LAYERSHELLQT
    if (QGuiApplication::platformName() == QLatin1String("wayland")) {
        auto *ls = LayerShellQt::Window::get(window);
        if (ls) {
            ls->setLayer(LayerShellQt::Window::LayerOverlay);
            ls->setAnchors(
                LayerShellQt::Window::Anchors(LayerShellQt::Window::AnchorTop) |
                LayerShellQt::Window::AnchorLeft
            );
            ls->setMargins(QMargins(0, 40, 0, 0));
            // Ignore compositor bar exclusive zones so edge-docked pills sit flush at monitor edge.
            ls->setExclusiveZone(-1);
            ls->setKeyboardInteractivity(LayerShellQt::Window::KeyboardInteractivityOnDemand);
            ls->setActivateOnShow(true);
            ls->setWantsToBeOnActiveScreen(true);
            ls->setScope(QStringLiteral("acu-pill"));
        }
    }
#endif
#ifdef Q_OS_MACOS
    acuConfigureMacOSWindow(window, false, true);
#endif
#ifdef Q_OS_WIN
    HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (hwnd) {
        LONG_PTR ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_TOPMOST | WS_EX_TOOLWINDOW);
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    }
#endif
}

void OverlayHelper::setPillKeyboardInteractive(QQuickWindow *window, bool interactive) {
    if (!window)
        return;

#ifdef ACU_HAS_LAYERSHELLQT
    if (QGuiApplication::platformName() == QLatin1String("wayland")) {
        auto *ls = LayerShellQt::Window::get(window);
        if (ls) {
            ls->setKeyboardInteractivity(
                interactive ? LayerShellQt::Window::KeyboardInteractivityOnDemand
                            : LayerShellQt::Window::KeyboardInteractivityNone
            );
            ls->setActivateOnShow(interactive);
        }
    }
#endif
    if (interactive) {
        window->requestActivate();
    }
}

void OverlayHelper::applyPillGeometry(
    QQuickWindow *window,
    int x,
    int y,
    int width,
    int height,
    bool edgeDocked,
    const QString &edge
) {
    if (!window)
        return;

    const int safeW = qMax(1, width);
    const int safeH = qMax(1, height);

#ifdef ACU_HAS_LAYERSHELLQT
    if (QGuiApplication::platformName() == QLatin1String("wayland")) {
        auto *ls = LayerShellQt::Window::get(window);
        if (ls) {
            ls->setExclusiveZone(-1);
            if (edgeDocked) {
                if (edge == QLatin1String("bottom")) {
                    ls->setAnchors(
                        LayerShellQt::Window::Anchors(LayerShellQt::Window::AnchorBottom) |
                        LayerShellQt::Window::AnchorLeft
                    );
                    ls->setMargins(QMargins(qMax(0, x), 0, 0, 0));
                } else if (edge == QLatin1String("left")) {
                    ls->setAnchors(
                        LayerShellQt::Window::Anchors(LayerShellQt::Window::AnchorTop) |
                        LayerShellQt::Window::AnchorLeft
                    );
                    ls->setMargins(QMargins(0, qMax(0, y), 0, 0));
                } else if (edge == QLatin1String("right")) {
                    ls->setAnchors(
                        LayerShellQt::Window::Anchors(LayerShellQt::Window::AnchorTop) |
                        LayerShellQt::Window::AnchorRight
                    );
                    ls->setMargins(QMargins(0, qMax(0, y), 0, 0));
                } else {
                    ls->setAnchors(
                        LayerShellQt::Window::Anchors(LayerShellQt::Window::AnchorTop) |
                        LayerShellQt::Window::AnchorLeft
                    );
                    ls->setMargins(QMargins(qMax(0, x), 0, 0, 0));
                }
            } else {
                ls->setAnchors(
                    LayerShellQt::Window::Anchors(LayerShellQt::Window::AnchorTop) |
                    LayerShellQt::Window::AnchorLeft
                );
                ls->setMargins(QMargins(qMax(0, x), qMax(0, y), 0, 0));
            }
            ls->setDesiredSize(QSize(safeW, safeH));
            window->resize(safeW, safeH);
            window->requestUpdate();
            return;
        }
    }
#endif
    window->setGeometry(x, y, safeW, safeH);
}

bool OverlayHelper::queryGlobalCursorPos(QPointF &outPos) {
    if (QGuiApplication::platformName() != QLatin1String("wayland"))
        return false;
    const QString sig = qEnvironmentVariable("HYPRLAND_INSTANCE_SIGNATURE");
    if (sig.isEmpty())
        return false;
    QString runtimeDir = qEnvironmentVariable("XDG_RUNTIME_DIR");
    if (runtimeDir.isEmpty())
        runtimeDir = QStringLiteral("/tmp");
    const QString sockPath =
        runtimeDir + QStringLiteral("/hypr/") + sig + QStringLiteral("/.socket.sock");

    QLocalSocket sock;
    sock.connectToServer(sockPath);
    if (!sock.waitForConnected(25))
        return false;
    sock.write("j/cursorpos");
    sock.flush();
    if (!sock.waitForReadyRead(25))
        return false;
    const QJsonObject obj = QJsonDocument::fromJson(sock.readAll()).object();
    if (!obj.contains(QStringLiteral("x")) || !obj.contains(QStringLiteral("y")))
        return false;
    outPos = QPointF(obj.value(QStringLiteral("x")).toDouble(),
                     obj.value(QStringLiteral("y")).toDouble());
    return true;
}
