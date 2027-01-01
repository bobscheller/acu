#include "hud_controller.h"

#include "ipc_client.h"
#include "overlay_helper.h"
#include "theme.h"

#include <QGuiApplication>
#include <QJsonArray>
#include <QPoint>
#include <QVariantMap>

HudController::HudController(IpcClient *ipc, Theme *theme, QObject *parent)
    : QObject(parent),
      m_ipc(ipc),
      m_theme(theme),
      m_layout(QGuiApplication::platformName() != QLatin1String("offscreen")) {
    m_annotationTtlTimer.setSingleShot(true);
    connect(&m_annotationTtlTimer, &QTimer::timeout, this, &HudController::clearAnnotations);

    m_cursorFadeTimer.setSingleShot(true);
    m_cursorFadeTimer.setInterval(1200);
    connect(&m_cursorFadeTimer, &QTimer::timeout, this, [this] {
        if (m_state == QLatin1String("IDLE") || m_state == QLatin1String("PAUSED_BY_USER") ||
            m_state == QLatin1String("STOPPED")) {
            if (m_cursorVisible) {
                m_cursorVisible = false;
                emit cursorChanged();
            }
        }
    });

    m_tooltipTimer.setSingleShot(true);
    m_tooltipTimer.setInterval(300);
    connect(&m_tooltipTimer, &QTimer::timeout, this, [this] {
        if (m_layout.minimized() || m_layout.dragging() || m_cleanCaptureActive ||
            m_pendingTooltipText.isEmpty())
            return;
        if (m_tooltipText != m_pendingTooltipText) {
            m_tooltipText = m_pendingTooltipText;
            emit tooltipChanged();
        }
    });

    if (m_ipc) {
        connect(m_ipc, &IpcClient::connectedChanged, this, [this] {
            if (!m_ipc->isConnected() && m_liveActive) {
                m_liveActive = false;
                m_micLevel = 0.0;
                m_liveStatus = QStringLiteral("off");
                m_privacyBlackout = false;
                emit liveChanged();
            }
            emit ipcChanged();
        });
        connect(m_ipc, &IpcClient::notificationReceived, this, &HudController::handleNotification);
        connect(m_ipc, &IpcClient::requestReceived, this, &HudController::handleRequest);
        connect(m_ipc, &IpcClient::responseReceived, this, &HudController::handleResponse);
    }
}

void HudController::registerWindows(QQuickWindow *overlayWindow, QQuickWindow *pillWindow) {
    m_overlayWindow = overlayWindow;
    m_pillWindow = pillWindow;
    m_layout.attachPillWindow(pillWindow);
    emit layoutChanged();
}

void HudController::registerSettingsWindow(QQuickWindow *settingsWindow) {
    m_settingsWindow = settingsWindow;
}

bool HudController::connected() const {
    return m_ipc && m_ipc->isConnected();
}

void HudController::submitPrompt(const QString &text) {
    const QString trimmed = text.trimmed();
    if (trimmed.isEmpty())
        return;

    m_fallbackNotice.clear();
    emit fallbackChanged();
    m_intentText = trimmed;
    emit intentChanged();

    if (m_mode == QLatin1String("execute")) {
        releaseKeyboardFocus();
    }

    if (m_ipc && m_ipc->isConnected()) {
        QJsonObject params{
            {QStringLiteral("goal"), trimmed},
            {QStringLiteral("mode"), m_mode},
            {QStringLiteral("model"), m_modelTier},
            {QStringLiteral("wait"), false},
        };
        m_ipc->sendRequest(QStringLiteral("core.submitPrompt"), params);
    } else {
        m_statusText = QStringLiteral("Daemon offline (run `acu daemon` or `acu toggle`)");
        emit statusChanged();
    }
}

void HudController::toggleMode() {
    m_mode = (m_mode == QLatin1String("execute")) ? QStringLiteral("guide")
                                                  : QStringLiteral("execute");
    emit modeChanged();
}

void HudController::cycleModelTier() {
    static const QStringList tiers{
        QStringLiteral("fast"),
        QStringLiteral("balanced"),
        QStringLiteral("reasoning"),
        QStringLiteral("lite"),
    };
    const int idx = tiers.indexOf(m_modelTier);
    m_modelTier = tiers.at((idx + 1) % tiers.size());
    emit modelTierChanged();
}

void HudController::togglePill() {
    if (!m_pillVisible) {
        setPillVisible(true);
        setMinimized(false);
    } else {
        toggleMinimized();
    }
}

void HudController::setPillVisible(bool visible) {
    if (m_pillVisible != visible) {
        m_pillVisible = visible;
        emit pillVisibleChanged();
    }
    if (m_pillWindow) {
        OverlayHelper::setPillKeyboardInteractive(m_pillWindow, visible && !m_layout.minimized());
    }
}

void HudController::setMinimized(bool minimized) {
    hideTooltip();
    if (minimized) {
        releaseKeyboardFocus();
    } else if (!m_pillVisible) {
        m_pillVisible = true;
        emit pillVisibleChanged();
    }
    const bool changed = m_layout.setMinimized(minimized);
    if (!minimized && m_pillWindow) {
        OverlayHelper::setPillKeyboardInteractive(m_pillWindow, true);
    }
    if (changed) {
        emit layoutChanged();
    }
}

void HudController::toggleMinimized() {
    setMinimized(!m_layout.minimized());
}

void HudController::updateOpenHeight(int height) {
    m_layout.updateOpenHeight(height);
}

void HudController::beginDrag(double localX, double localY) {
    hideTooltip();
    m_layout.beginDrag(localX, localY);
    emit layoutChanged();
}

void HudController::updateDrag(double localX, double localY) {
    if (!m_layout.dragging())
        return;
    m_layout.updateDrag(localX, localY);
    emit layoutChanged();
}

bool HudController::endDrag() {
    const bool moved = m_layout.endDrag();
    emit layoutChanged();
    return moved;
}

void HudController::showTooltip(const QString &text, double anchorLocalX, double anchorLocalY) {
    if (m_layout.minimized() || m_layout.dragging() || text.isEmpty()) {
        hideTooltip();
        return;
    }
    const QPoint pt = m_layout.clampTooltipAnchor(anchorLocalX, anchorLocalY);
    m_tooltipX = pt.x();
    m_tooltipY = pt.y();
    m_pendingTooltipText = text;
    if (!m_tooltipText.isEmpty()) {
        m_tooltipText = text;
    }
    emit tooltipChanged();
    if (m_tooltipText.isEmpty()) {
        m_tooltipTimer.start();
    }
}

void HudController::hideTooltip() {
    m_tooltipTimer.stop();
    m_pendingTooltipText.clear();
    if (!m_tooltipText.isEmpty()) {
        m_tooltipText.clear();
        emit tooltipChanged();
    }
}

void HudController::requestInputFocus() {
    if (m_pillWindow) {
        OverlayHelper::setPillKeyboardInteractive(m_pillWindow, true);
    }
}

void HudController::releaseKeyboardFocus() {
    if (m_pillWindow) {
        OverlayHelper::setPillKeyboardInteractive(m_pillWindow, false);
    }
}

void HudController::approveConfirmation() {
    if (!m_hasConfirmation)
        return;
    const QString id = m_confirmationId;
    m_hasConfirmation = false;
    m_confirmationId.clear();
    emit confirmationChanged();
    if (m_ipc && m_ipc->isConnected()) {
        m_ipc->sendRequest(
            QStringLiteral("core.confirmAction"),
            {{QStringLiteral("request_id"), id}, {QStringLiteral("approved"), true}}
        );
    }
    releaseKeyboardFocus();
}

void HudController::denyConfirmation() {
    if (!m_hasConfirmation)
        return;
    const QString id = m_confirmationId;
    m_hasConfirmation = false;
    m_confirmationId.clear();
    emit confirmationChanged();
    if (m_ipc && m_ipc->isConnected()) {
        m_ipc->sendRequest(
            QStringLiteral("core.confirmAction"),
            {{QStringLiteral("request_id"), id}, {QStringLiteral("approved"), false}}
        );
    }
}

void HudController::emergencyStop() {
    if (m_ipc && m_ipc->isConnected()) {
        m_ipc->sendRequest(
            QStringLiteral("core.emergencyStop"),
            {{QStringLiteral("reason"), QStringLiteral("HUD_STOP_BUTTON")}}
        );
    }
    m_state = QStringLiteral("PAUSED_BY_USER");
    m_statusText = QStringLiteral("Stopped by user");
    m_cursorVisible = false;
    emit stateChanged();
    emit statusChanged();
    emit cursorChanged();
}

void HudController::escapePressed() {
    if (m_ipc && m_ipc->isConnected()) {
        m_ipc->sendRequest(QStringLiteral("core.escapePressed"), {});
    }
    if (!m_escapeArmed || m_escapeTimer.elapsed() > 400) {
        m_escapeArmed = true;
        m_escapeTimer.restart();
        return;
    }
    m_escapeArmed = false;
    emergencyStop();
}

void HudController::clearAnnotations() {
    m_annotationTtlTimer.stop();
    if (!m_annotations.isEmpty()) {
        m_annotations.clear();
        emit annotationsChanged();
    }
    if (m_ipc && m_ipc->isConnected()) {
        m_ipc->sendRequest(QStringLiteral("core.clearAnnotations"), {});
    }
}

void HudController::guideNextStep() {
    if (m_ipc && m_ipc->isConnected()) {
        m_ipc->sendRequest(QStringLiteral("core.guideNextStep"), {{QStringLiteral("wait"), false}});
    }
}

void HudController::toggleGuideAutoAdvance() {
    const bool next = !m_guideAutoAdvance;
    m_guideAutoAdvance = next;
    emit guideChanged();
    if (m_ipc && m_ipc->isConnected()) {
        m_ipc->sendRequest(
            QStringLiteral("core.setGuideAutoAdvance"),
            {{QStringLiteral("enabled"), next}}
        );
    }
}

void HudController::dismissGuide() {
    m_guideActive = false;
    m_guideSummary.clear();
    m_guideDone = false;
    emit guideChanged();
    clearAnnotations();
}

void HudController::applyGuideState(const QJsonObject &params) {
    m_guideActive = params.value(QStringLiteral("active")).toBool(m_guideActive);
    if (params.contains(QStringLiteral("goal")))
        m_guideGoal = params.value(QStringLiteral("goal")).toString();
    if (params.contains(QStringLiteral("summary")))
        m_guideSummary = params.value(QStringLiteral("summary")).toString();
    if (params.contains(QStringLiteral("step")))
        m_guideStep = qMax(1, params.value(QStringLiteral("step")).toInt(m_guideStep));
    if (params.contains(QStringLiteral("done")))
        m_guideDone = params.value(QStringLiteral("done")).toBool(false);
    if (params.contains(QStringLiteral("auto_advance")))
        m_guideAutoAdvance = params.value(QStringLiteral("auto_advance")).toBool(m_guideAutoAdvance);
    emit guideChanged();
}

void HudController::toggleLive() {
    if (m_ipc && m_ipc->isConnected()) {
        m_ipc->sendRequest(QStringLiteral("core.toggleLive"), {});
    } else {
        m_statusText = QStringLiteral("Daemon offline (run `acu daemon` or `acu toggle`)");
        emit statusChanged();
    }
}

void HudController::toggleMic() {
    if (m_ipc && m_ipc->isConnected()) {
        m_ipc->sendRequest(QStringLiteral("core.toggleMic"), {});
    } else {
        m_statusText = QStringLiteral("Daemon offline (run `acu daemon` or `acu toggle`)");
        emit statusChanged();
    }
}

void HudController::openSettings() {
    hideTooltip();
    releaseKeyboardFocus();
    if (m_ipc && m_ipc->isConnected()) {
        m_pendingSettingsReqId = m_ipc->sendRequest(QStringLiteral("core.getSettings"), {});
    }
    if (m_settingsWindow) {
        m_settingsWindow->show();
        m_settingsWindow->raise();
        m_settingsWindow->requestActivate();
    }
}

void HudController::closeSettings() {
    if (m_settingsWindow) {
        m_settingsWindow->hide();
    }
}

void HudController::saveSettings(const QVariantMap &patch) {
    if (m_ipc && m_ipc->isConnected()) {
        m_pendingSettingsReqId = m_ipc->sendRequest(
            QStringLiteral("core.updateSettings"),
            QJsonObject::fromVariantMap(patch)
        );
    }
}

void HudController::testEndpoint(const QVariantMap &params) {
    if (m_ipc && m_ipc->isConnected()) {
        m_endpointTestResult = {{QStringLiteral("testing"), true}};
        emit endpointTestResultChanged();
        m_pendingTestReqId = m_ipc->sendRequest(
            QStringLiteral("core.testEndpoint"),
            QJsonObject::fromVariantMap(params)
        );
    } else {
        m_endpointTestResult = {
            {QStringLiteral("ok"), false},
            {QStringLiteral("error"), QStringLiteral("Daemon offline")}
        };
        emit endpointTestResultChanged();
    }
}

void HudController::applySettings(const QJsonObject &settingsObj) {
    m_settings = settingsObj.toVariantMap();
    if (m_theme) {
        m_theme->applySettingsTheme(settingsObj.value(QStringLiteral("theme")).toObject());
    }
    emit settingsChanged();
}

void HudController::handleResponse(int id, const QJsonValue &result, const QJsonObject &error) {
    if (id == m_pendingSettingsReqId) {
        m_pendingSettingsReqId = -1;
        if (error.isEmpty() && result.isObject()) {
            applySettings(result.toObject());
        }
    } else if (id == m_pendingTestReqId) {
        m_pendingTestReqId = -1;
        if (!error.isEmpty()) {
            m_endpointTestResult = {
                {QStringLiteral("ok"), false},
                {QStringLiteral("error"), error.value(QStringLiteral("message")).toString()}
            };
        } else if (result.isObject()) {
            m_endpointTestResult = result.toObject().toVariantMap();
        }
        emit endpointTestResultChanged();
    }
}

void HudController::applyLiveState(const QJsonObject &params) {
    m_liveActive = params.value(QStringLiteral("live_active")).toBool(m_liveActive);
    m_micMuted = params.value(QStringLiteral("mic_muted")).toBool(m_micMuted);
    m_micLevel = params.value(QStringLiteral("mic_level")).toDouble(m_micLevel);
    const QString status = params.contains(QStringLiteral("live_status"))
                               ? params.value(QStringLiteral("live_status")).toString()
                               : params.value(QStringLiteral("connection_state")).toString();
    if (!status.isEmpty())
        m_liveStatus = status;
    if (params.contains(QStringLiteral("user_transcript")))
        m_userTranscript = params.value(QStringLiteral("user_transcript")).toString();
    if (params.contains(QStringLiteral("agent_transcript")))
        m_agentTranscript = params.value(QStringLiteral("agent_transcript")).toString();
    if (params.contains(QStringLiteral("privacy_blackout")))
        m_privacyBlackout = params.value(QStringLiteral("privacy_blackout")).toBool(false);
    emit liveChanged();
}

void HudController::applyState(const QJsonObject &params) {
    const QString nextState = params.value(QStringLiteral("state")).toString();
    if (!nextState.isEmpty() && nextState != m_state) {
        m_state = nextState;
        emit stateChanged();
    }

    const QString summary = params.value(QStringLiteral("summary")).toString();
    const QString reason = params.value(QStringLiteral("reason")).toString();
    const QString nextStatus = !reason.isEmpty() ? reason : summary;
    if (!nextStatus.isEmpty()) {
        m_statusText = nextStatus;
        emit statusChanged();
    }

    if (m_state == QLatin1String("IDLE") || m_state == QLatin1String("PAUSED_BY_USER") ||
        m_state == QLatin1String("STOPPED")) {
        // Clear the user's submitted prompt intent once a terminal summary/reason arrives
        // so the HUD ticker surfaces Gemini's actual answer instead of masking it.
        if (!nextStatus.isEmpty() && !m_intentText.isEmpty()) {
            m_intentText.clear();
            emit intentChanged();
        }
        if (m_hasConfirmation) {
            m_hasConfirmation = false;
            m_confirmationId.clear();
            emit confirmationChanged();
        }
        m_cursorFadeTimer.stop();
        if (m_cursorVisible) {
            m_cursorVisible = false;
            emit cursorChanged();
        }
    }
}

void HudController::applyAnnotations(const QJsonObject &params) {
    const bool clearExisting = params.value(QStringLiteral("clear_existing")).toBool(true);
    const int defaultTtl = params.value(QStringLiteral("ttl_ms")).toInt(15000);
    const QJsonArray arr = params.value(QStringLiteral("annotations")).toArray();

    QVariantList nextList = clearExisting ? QVariantList{} : m_annotations;
    int maxTtl = defaultTtl;

    int stepNum = nextList.size() + 1;
    int badgeNum = 1;
    if (!clearExisting) {
        for (const QVariant &existing : nextList) {
            if (existing.toMap().value(QStringLiteral("kind")).toString() ==
                QLatin1String("step_badge"))
                badgeNum++;
        }
    }
    for (const QJsonValue &val : arr) {
        if (!val.isObject())
            continue;
        const QJsonObject obj = val.toObject();
        const QString kind =
            obj.value(QStringLiteral("kind")).toString(QStringLiteral("highlight_box"));
        QVariantMap item;
        item[QStringLiteral("id")] =
            obj.value(QStringLiteral("id")).toString(QStringLiteral("ann-%1").arg(stepNum));
        item[QStringLiteral("kind")] = kind;
        item[QStringLiteral("x")] = obj.value(QStringLiteral("x")).toDouble(500.0);
        item[QStringLiteral("y")] = obj.value(QStringLiteral("y")).toDouble(500.0);
        item[QStringLiteral("width")] = obj.value(QStringLiteral("width")).toDouble(120.0);
        item[QStringLiteral("height")] = obj.value(QStringLiteral("height")).toDouble(56.0);
        const double toX = obj.contains(QStringLiteral("to_x"))
                               ? obj.value(QStringLiteral("to_x")).toDouble()
                               : obj.value(QStringLiteral("toX"))
                                     .toDouble(item[QStringLiteral("x")].toDouble());
        const double toY = obj.contains(QStringLiteral("to_y"))
                               ? obj.value(QStringLiteral("to_y")).toDouble()
                               : obj.value(QStringLiteral("toY"))
                                     .toDouble(item[QStringLiteral("y")].toDouble());
        item[QStringLiteral("toX")] = toX;
        item[QStringLiteral("toY")] = toY;
        item[QStringLiteral("label")] = obj.value(QStringLiteral("label")).toString();
        const QString colorRole =
            obj.contains(QStringLiteral("color_role"))
                ? obj.value(QStringLiteral("color_role")).toString()
                : obj.value(QStringLiteral("colorRole")).toString(QStringLiteral("accent"));
        item[QStringLiteral("colorRole")] =
            colorRole.isEmpty() ? QStringLiteral("accent") : colorRole;
        if (kind == QLatin1String("step_badge")) {
            item[QStringLiteral("stepIndex")] =
                obj.contains(QStringLiteral("step"))
                    ? obj.value(QStringLiteral("step")).toInt(badgeNum)
                    : badgeNum;
            badgeNum++;
        } else {
            item[QStringLiteral("stepIndex")] = stepNum;
        }
        const int itemTtl = obj.contains(QStringLiteral("ttl_ms"))
                                ? obj.value(QStringLiteral("ttl_ms")).toInt(defaultTtl)
                                : obj.value(QStringLiteral("ttlMs")).toInt(defaultTtl);
        if (itemTtl > maxTtl)
            maxTtl = itemTtl;
        nextList.append(item);
        stepNum++;
    }

    m_annotations = nextList;
    emit annotationsChanged();

    if (m_annotations.isEmpty()) {
        m_annotationTtlTimer.stop();
    } else if (maxTtl > 0) {
        m_annotationTtlTimer.start(maxTtl);
    }
}

void HudController::handleNotification(const QString &method, const QJsonObject &params) {
    if (method == QLatin1String("hud.setState")) {
        applyState(params);
    } else if (method == QLatin1String("hud.setLiveState")) {
        applyLiveState(params);
    } else if (method == QLatin1String("hud.setSettings")) {
        const QJsonObject settingsObj = params.contains(QStringLiteral("settings"))
                                            ? params.value(QStringLiteral("settings")).toObject()
                                            : params;
        applySettings(settingsObj);
    } else if (method == QLatin1String("hud.intent")) {
        const QString intent = params.value(QStringLiteral("intent")).toString();
        if (!intent.isEmpty()) {
            m_intentText = intent;
            emit intentChanged();
        }
    } else if (method == QLatin1String("hud.fallback")) {
        m_fallbackNotice = QStringLiteral("Switched model: %1 -> %2")
                               .arg(params.value(QStringLiteral("from")).toString(),
                                    params.value(QStringLiteral("to")).toString());
        emit fallbackChanged();
    } else if (method == QLatin1String("hud.moveAgentCursor")) {
        m_cursorVisible = true;
        m_cursorNormX = params.value(QStringLiteral("norm_x")).toDouble(m_cursorNormX);
        m_cursorNormY = params.value(QStringLiteral("norm_y")).toDouble(m_cursorNormY);
        m_cursorAction = params.value(QStringLiteral("action")).toString();
        const QString intent = params.value(QStringLiteral("intent")).toString();
        if (!intent.isEmpty()) {
            m_intentText = intent;
            emit intentChanged();
        }
        m_cursorFadeTimer.start();
        emit cursorChanged();
    } else if (method == QLatin1String("hud.showClickRipple")) {
        m_rippleNormX = params.value(QStringLiteral("norm_x")).toDouble(m_cursorNormX);
        m_rippleNormY = params.value(QStringLiteral("norm_y")).toDouble(m_cursorNormY);
        m_rippleCounter++;
        emit rippleTriggered();
    } else if (method == QLatin1String("hud.setAnnotations")) {
        applyAnnotations(params);
    } else if (method == QLatin1String("hud.clearAnnotations")) {
        m_annotationTtlTimer.stop();
        if (!m_annotations.isEmpty()) {
            m_annotations.clear();
            emit annotationsChanged();
        }
    } else if (method == QLatin1String("hud.setGuideState")) {
        applyGuideState(params);
    } else if (method == QLatin1String("hud.setPillVisible")) {
        setPillVisible(params.value(QStringLiteral("visible")).toBool(true));
    } else if (method == QLatin1String("hud.togglePill")) {
        togglePill();
    } else if (method == QLatin1String("hud.requestConfirmation")) {
        m_hasConfirmation = true;
        m_confirmationId = params.value(QStringLiteral("request_id")).toString();
        m_confirmationAction = params.value(QStringLiteral("action")).toString();
        m_confirmationIntent = params.value(QStringLiteral("intent")).toString();
        m_confirmationReason = params.value(QStringLiteral("reason")).toString();
        m_confirmationCategory = params.value(QStringLiteral("category")).toString();
        setPillVisible(true);
        setMinimized(false);
        emit confirmationChanged();
    } else if (method == QLatin1String("hud.restoreAfterCapture")) {
        if (m_cleanCaptureActive) {
            m_cleanCaptureActive = false;
            emit cleanCaptureActiveChanged();
        }
    }
}

void HudController::handleRequest(
    const QJsonValue &id, const QString &method, const QJsonObject &params
) {
    Q_UNUSED(params);
    if (method == QLatin1String("hud.prepareCleanCapture")) {
        const bool hasVisibleOverlay =
            m_cursorVisible || !m_annotations.isEmpty() || !m_tooltipText.isEmpty() ||
            (m_pillVisible && !m_layout.minimized());
        hideTooltip();
        if (!m_cleanCaptureActive) {
            m_cleanCaptureActive = true;
            emit cleanCaptureActiveChanged();
        }
        // Why: Skip the 28 ms compositor flush when nothing large is painted (e.g. hidden
        // or minimized to the slim edge pill with no cursor/annotations visible).
        if (!hasVisibleOverlay) {
            if (m_ipc) {
                m_ipc->sendResponse(id, {{QStringLiteral("clean"), true}});
            }
            return;
        }
        if (m_overlayWindow)
            m_overlayWindow->update();
        if (m_pillWindow)
            m_pillWindow->update();

        // Why: Wait 14 ms (~1 frame @ 60–120 Hz) so the Wayland/Quartz compositor flushes
        // the transparent HUD frame before `grim`/`screencapture` grabs the desktop.
        QTimer::singleShot(14, this, [this, id] {
            if (m_ipc) {
                m_ipc->sendResponse(id, {{QStringLiteral("clean"), true}});
            }
        });
        return;
    }

    if (method == QLatin1String("hud.restoreAfterCapture")) {
        if (m_cleanCaptureActive) {
            m_cleanCaptureActive = false;
            emit cleanCaptureActiveChanged();
        }
        if (m_ipc) {
            m_ipc->sendResponse(id, {{QStringLiteral("clean"), false}});
        }
        return;
    }

    if (m_ipc) {
        m_ipc->sendResponse(id, {{QStringLiteral("ok"), true}});
    }
}
