#include "hud_layout.h"

#include "overlay_helper.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QScreen>
#include <QStandardPaths>
#include <cmath>

HudLayout::HudLayout(bool persistLayout)
    : m_persistLayout(persistLayout) {}

void HudLayout::attachPillWindow(QQuickWindow *pillWindow) {
    m_pillWindow = pillWindow;
    const QRect geom = activeScreenGeometry();
    m_openX = qMax(kOpenMargin, (geom.width() - kOpenWidth) / 2);
    m_openY = 40;
    m_edgeOffset = qMax(kEdgeMargin, (geom.width() - kPillLong) / 2);
    load();
    syncPillGeometry();
}

QString HudLayout::layoutFilePath() const {
#if defined(Q_OS_WIN) || defined(Q_OS_MACOS)
    return QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation) +
           QStringLiteral("/hud_layout.json");
#else
    return QDir::homePath() + QStringLiteral("/.local/state/acu/hud_layout.json");
#endif
}

QRect HudLayout::activeScreenGeometry() const {
    QScreen *scr = m_pillWindow ? m_pillWindow->screen() : nullptr;
    if (!scr)
        scr = QGuiApplication::primaryScreen();
    if (scr && scr->geometry().width() > 0 && scr->geometry().height() > 0)
        return scr->geometry();
    return QRect(0, 0, 1600, 1000);
}

QPoint HudLayout::currentWindowTopLeft() const {
    const QRect geom = activeScreenGeometry();
    if (m_minimized) {
        if (m_dockEdge == QLatin1String("bottom"))
            return QPoint(m_edgeOffset, geom.height() - kPillShort);
        if (m_dockEdge == QLatin1String("left"))
            return QPoint(0, m_edgeOffset);
        if (m_dockEdge == QLatin1String("right"))
            return QPoint(geom.width() - kPillShort, m_edgeOffset);
        return QPoint(m_edgeOffset, 0);
    }
    return QPoint(m_openX, m_openY);
}

void HudLayout::syncPillGeometry() {
    if (!m_pillWindow)
        return;

    const QRect geom = activeScreenGeometry();
    if (m_minimized) {
        const bool horizontal =
            (m_dockEdge == QLatin1String("top") || m_dockEdge == QLatin1String("bottom"));
        const int w = horizontal ? kPillLong : kPillShort;
        const int h = horizontal ? kPillShort : kPillLong;
        const int axisLen = horizontal ? geom.width() : geom.height();
        const int clampedOffset =
            qBound(kEdgeMargin, m_edgeOffset, qMax(kEdgeMargin, axisLen - kPillLong - kEdgeMargin));
        m_edgeOffset = clampedOffset;

        int x = 0;
        int y = 0;
        if (m_dockEdge == QLatin1String("bottom")) {
            x = clampedOffset;
            y = qMax(0, geom.height() - h);
        } else if (m_dockEdge == QLatin1String("left")) {
            x = 0;
            y = clampedOffset;
        } else if (m_dockEdge == QLatin1String("right")) {
            x = qMax(0, geom.width() - w);
            y = clampedOffset;
        } else {
            x = clampedOffset;
            y = 0;
        }
        OverlayHelper::applyPillGeometry(m_pillWindow, x, y, w, h, true, m_dockEdge);
    } else {
        const int w = kOpenWidth;
        const int h = qMax(kMinOpenHeight, m_openHeight);
        const int maxX = qMax(kOpenMargin, geom.width() - w - kOpenMargin);
        const int maxY = qMax(kOpenMargin, geom.height() - h - kOpenMargin);
        m_openX = qBound(kOpenMargin, m_openX, maxX);
        m_openY = qBound(kOpenMargin, m_openY, maxY);
        OverlayHelper::applyPillGeometry(m_pillWindow, m_openX, m_openY, w, h, false, m_dockEdge);
    }
}

void HudLayout::load() {
    if (!m_persistLayout)
        return;
    QFile f(layoutFilePath());
    if (!f.open(QIODevice::ReadOnly))
        return;
    const QJsonObject obj = QJsonDocument::fromJson(f.readAll()).object();
    if (obj.contains(QStringLiteral("open_x")))
        m_openX = obj.value(QStringLiteral("open_x")).toInt(m_openX);
    if (obj.contains(QStringLiteral("open_y")))
        m_openY = obj.value(QStringLiteral("open_y")).toInt(m_openY);
    if (obj.contains(QStringLiteral("edge_offset")))
        m_edgeOffset = obj.value(QStringLiteral("edge_offset")).toInt(m_edgeOffset);
    const QString edge = obj.value(QStringLiteral("dock_edge")).toString();
    if (edge == QLatin1String("top") || edge == QLatin1String("bottom") ||
        edge == QLatin1String("left") || edge == QLatin1String("right")) {
        m_dockEdge = edge;
    }
}

void HudLayout::save() const {
    if (!m_persistLayout)
        return;
    const QString path = layoutFilePath();
    QDir().mkpath(QFileInfo(path).absolutePath());
    QFile f(path);
    if (!f.open(QIODevice::WriteOnly | QIODevice::Truncate))
        return;
    const QJsonObject obj{
        {QStringLiteral("open_x"), m_openX},
        {QStringLiteral("open_y"), m_openY},
        {QStringLiteral("dock_edge"), m_dockEdge},
        {QStringLiteral("edge_offset"), m_edgeOffset},
    };
    f.write(QJsonDocument(obj).toJson(QJsonDocument::Compact));
}

bool HudLayout::setMinimized(bool minimized) {
    const bool changed = (m_minimized != minimized);
    m_minimized = minimized;
    if (m_minimized &&
        (m_dockEdge == QLatin1String("top") || m_dockEdge == QLatin1String("bottom"))) {
        const int center = m_openX + kOpenWidth / 2;
        const QRect geom = activeScreenGeometry();
        if (m_edgeOffset < 0) {
            m_edgeOffset = center - kPillLong / 2;
        } else {
            m_edgeOffset = qBound(
                kEdgeMargin,
                m_edgeOffset,
                qMax(kEdgeMargin, geom.width() - kPillLong - kEdgeMargin)
            );
        }
    }
    syncPillGeometry();
    save();
    return changed;
}

bool HudLayout::updateOpenHeight(int height) {
    const int safeH = qMax(kMinOpenHeight, height);
    if (safeH == m_openHeight)
        return false;
    m_openHeight = safeH;
    if (!m_minimized)
        syncPillGeometry();
    return true;
}

void HudLayout::beginDrag(double localX, double localY) {
    m_dragging = true;
    m_dragMoved = false;
    m_pressLocal = QPointF(localX, localY);
    QPointF globalPos;
    if (OverlayHelper::queryGlobalCursorPos(globalPos)) {
        m_useGlobalCursor = true;
        m_dragStartGlobal = globalPos;
        const QRect geom = activeScreenGeometry();
        const QPoint topLeft = currentWindowTopLeft();
        m_dragOffset = globalPos - QPointF(geom.x() + topLeft.x(), geom.y() + topLeft.y());
    } else {
        m_useGlobalCursor = false;
    }
}

void HudLayout::updateDrag(double localX, double localY) {
    if (!m_dragging)
        return;

    const QRect geom = activeScreenGeometry();
    QPointF globalPos;
    QPointF targetTopLeft;
    QPointF pointerLocal;

    if (m_useGlobalCursor && OverlayHelper::queryGlobalCursorPos(globalPos)) {
        const QPointF delta = globalPos - m_dragStartGlobal;
        if (!m_dragMoved && std::hypot(delta.x(), delta.y()) >= 5.0)
            m_dragMoved = true;
        targetTopLeft = (globalPos - m_dragOffset) - QPointF(geom.x(), geom.y());
        pointerLocal = globalPos - QPointF(geom.x(), geom.y());
    } else {
        const QPointF delta(localX - m_pressLocal.x(), localY - m_pressLocal.y());
        if (!m_dragMoved && std::hypot(delta.x(), delta.y()) >= 5.0)
            m_dragMoved = true;
        const QPoint cur = currentWindowTopLeft();
        targetTopLeft = QPointF(cur.x() + delta.x(), cur.y() + delta.y());
        pointerLocal = QPointF(cur.x() + localX, cur.y() + localY);
    }

    if (!m_minimized) {
        const int maxX = qMax(kOpenMargin, geom.width() - kOpenWidth - kOpenMargin);
        const int maxY =
            qMax(kOpenMargin, geom.height() - qMax(kMinOpenHeight, m_openHeight) - kOpenMargin);
        m_openX = qBound(kOpenMargin, int(qRound(targetTopLeft.x())), maxX);
        m_openY = qBound(kOpenMargin, int(qRound(targetTopLeft.y())), maxY);
    } else {
        const double px = qBound(0.0, pointerLocal.x(), double(geom.width()));
        const double py = qBound(0.0, pointerLocal.y(), double(geom.height()));

        double dTop = py;
        double dBottom = double(geom.height()) - py;
        double dLeft = px;
        double dRight = double(geom.width()) - px;

        // Slight stickiness on the current docked edge avoids jitter near screen corners.
        if (m_dockEdge == QLatin1String("top") && dTop <= 48.0) dTop -= 24.0;
        if (m_dockEdge == QLatin1String("bottom") && dBottom <= 48.0) dBottom -= 24.0;
        if (m_dockEdge == QLatin1String("left") && dLeft <= 48.0) dLeft -= 24.0;
        if (m_dockEdge == QLatin1String("right") && dRight <= 48.0) dRight -= 24.0;

        QString nextEdge = QStringLiteral("top");
        double best = dTop;
        if (dBottom < best) { best = dBottom; nextEdge = QStringLiteral("bottom"); }
        if (dLeft < best) { best = dLeft; nextEdge = QStringLiteral("left"); }
        if (dRight < best) { nextEdge = QStringLiteral("right"); }

        m_dockEdge = nextEdge;
        const bool horizontal =
            (nextEdge == QLatin1String("top") || nextEdge == QLatin1String("bottom"));
        if (horizontal) {
            m_edgeOffset = qBound(
                kEdgeMargin,
                int(qRound(px - kPillLong / 2.0)),
                qMax(kEdgeMargin, geom.width() - kPillLong - kEdgeMargin)
            );
            const int openMaxX = qMax(kOpenMargin, geom.width() - kOpenWidth - kOpenMargin);
            m_openX = qBound(kOpenMargin, m_edgeOffset + kPillLong / 2 - kOpenWidth / 2, openMaxX);
            m_openY = (nextEdge == QLatin1String("bottom"))
                          ? qMax(kOpenMargin, geom.height() - qMax(kMinOpenHeight, m_openHeight) - 36)
                          : 40;
        } else {
            m_edgeOffset = qBound(
                kEdgeMargin,
                int(qRound(py - kPillLong / 2.0)),
                qMax(kEdgeMargin, geom.height() - kPillLong - kEdgeMargin)
            );
            const int openMaxY =
                qMax(kOpenMargin, geom.height() - qMax(kMinOpenHeight, m_openHeight) - kOpenMargin);
            m_openY = qBound(kOpenMargin, m_edgeOffset + kPillLong / 2 - m_openHeight / 2, openMaxY);
            m_openX = (nextEdge == QLatin1String("right"))
                          ? qMax(kOpenMargin, geom.width() - kOpenWidth - 28)
                          : 28;
        }
    }

    syncPillGeometry();
}

bool HudLayout::endDrag() {
    const bool moved = m_dragMoved;
    m_dragging = false;
    m_dragMoved = false;
    m_useGlobalCursor = false;
    save();
    return moved;
}

QPoint HudLayout::clampTooltipAnchor(double anchorLocalX, double anchorLocalY) const {
    const QRect geom = activeScreenGeometry();
    const int tx = qBound(16, m_openX + int(qRound(anchorLocalX)), qMax(16, geom.width() - 16));
    int ty = m_openY + int(qRound(anchorLocalY));
    if (ty + 34 > geom.height()) {
        // Flip above the HUD if parked at the very bottom edge of the screen.
        ty = qMax(8, m_openY - 34);
    }
    return QPoint(tx, ty);
}
