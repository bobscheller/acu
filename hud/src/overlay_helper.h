#pragma once

#include <QObject>
#include <QPointF>
#include <QQuickWindow>
#include <QString>

class OverlayHelper : public QObject {
    Q_OBJECT

public:
    explicit OverlayHelper(QObject *parent = nullptr);

    Q_INVOKABLE static void configureOverlayWindow(QQuickWindow *window);
    Q_INVOKABLE static void configurePillWindow(QQuickWindow *window);
    Q_INVOKABLE static void setPillKeyboardInteractive(QQuickWindow *window, bool interactive);
    Q_INVOKABLE static void applyPillGeometry(
        QQuickWindow *window,
        int x,
        int y,
        int width,
        int height,
        bool edgeDocked,
        const QString &edge
    );
    static bool queryGlobalCursorPos(QPointF &outPos);
};
