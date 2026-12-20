#pragma once

#include <QPoint>
#include <QPointF>
#include <QPointer>
#include <QQuickWindow>
#include <QRect>
#include <QString>

/**
 * Manages open HUD positioning, 4-edge minimized pill docking, pointer drag physics,
 * tooltip screen clamping, and JSON layout persistence (`hud_layout.json`).
 */
class HudLayout {
public:
    static constexpr int kOpenWidth = 720;
    static constexpr int kMinOpenHeight = 56;
    static constexpr int kPillLong = 84;
    static constexpr int kPillShort = 12;
    static constexpr int kEdgeMargin = 16;
    static constexpr int kOpenMargin = 8;

    explicit HudLayout(bool persistLayout = true);

    void attachPillWindow(QQuickWindow *pillWindow);

    bool minimized() const { return m_minimized; }
    QString dockEdge() const { return m_dockEdge; }
    int openX() const { return m_openX; }
    int openY() const { return m_openY; }
    int edgeOffset() const { return m_edgeOffset; }
    bool dragging() const { return m_dragging; }

    bool setMinimized(bool minimized);
    bool updateOpenHeight(int height);

    void beginDrag(double localX, double localY);
    void updateDrag(double localX, double localY);
    bool endDrag();

    void syncPillGeometry();
    QPoint clampTooltipAnchor(double anchorLocalX, double anchorLocalY) const;

private:
    QRect activeScreenGeometry() const;
    QPoint currentWindowTopLeft() const;
    QString layoutFilePath() const;
    void load();
    void save() const;

    QPointer<QQuickWindow> m_pillWindow;
    bool m_persistLayout = true;
    bool m_minimized = false;
    QString m_dockEdge = QStringLiteral("top");
    int m_openX = -1;
    int m_openY = 40;
    int m_openHeight = 58;
    int m_edgeOffset = -1;

    bool m_dragging = false;
    bool m_dragMoved = false;
    bool m_useGlobalCursor = false;
    QPointF m_pressLocal;
    QPointF m_dragStartGlobal;
    QPointF m_dragOffset;
};
