#pragma once

#include <QElapsedTimer>
#include <QJsonObject>
#include <QJsonValue>
#include <QObject>
#include <QPointer>
#include <QQuickWindow>
#include <QString>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>

#include "hud_layout.h"

class IpcClient;
class Theme;

/**
 * Bridges bidirectional JSON-RPC 2.0 notifications/requests between `acu-daemon`
 * and the QML HUD windows (`OverlayCanvas.qml` and `ControlPill.qml`), delegating
 * window drag/docking geometry to `HudLayout`.
 */
class HudController : public QObject {
    Q_OBJECT

    Q_PROPERTY(bool connected READ connected NOTIFY ipcChanged)
    Q_PROPERTY(bool pillVisible READ pillVisible WRITE setPillVisible NOTIFY pillVisibleChanged)
    Q_PROPERTY(bool minimized READ minimized WRITE setMinimized NOTIFY layoutChanged)
    Q_PROPERTY(QString dockEdge READ dockEdge NOTIFY layoutChanged)
    Q_PROPERTY(int openX READ openX NOTIFY layoutChanged)
    Q_PROPERTY(int openY READ openY NOTIFY layoutChanged)
    Q_PROPERTY(int edgeOffset READ edgeOffset NOTIFY layoutChanged)
    Q_PROPERTY(bool dragging READ dragging NOTIFY layoutChanged)
    Q_PROPERTY(QString tooltipText READ tooltipText NOTIFY tooltipChanged)
    Q_PROPERTY(int tooltipX READ tooltipX NOTIFY tooltipChanged)
    Q_PROPERTY(int tooltipY READ tooltipY NOTIFY tooltipChanged)
    Q_PROPERTY(bool cleanCaptureActive READ cleanCaptureActive NOTIFY cleanCaptureActiveChanged)
    Q_PROPERTY(QString state READ state NOTIFY stateChanged)
    Q_PROPERTY(QString mode READ mode NOTIFY modeChanged)
    Q_PROPERTY(QString modelTier READ modelTier NOTIFY modelTierChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusChanged)
    Q_PROPERTY(QString intentText READ intentText NOTIFY intentChanged)
    Q_PROPERTY(QString fallbackNotice READ fallbackNotice NOTIFY fallbackChanged)

    Q_PROPERTY(bool liveActive READ liveActive NOTIFY liveChanged)
    Q_PROPERTY(bool micMuted READ micMuted NOTIFY liveChanged)
    Q_PROPERTY(double micLevel READ micLevel NOTIFY liveChanged)
    Q_PROPERTY(QString liveStatus READ liveStatus NOTIFY liveChanged)
    Q_PROPERTY(QString userTranscript READ userTranscript NOTIFY liveChanged)
    Q_PROPERTY(QString agentTranscript READ agentTranscript NOTIFY liveChanged)
    Q_PROPERTY(bool privacyBlackout READ privacyBlackout NOTIFY liveChanged)

    Q_PROPERTY(bool cursorVisible READ cursorVisible NOTIFY cursorChanged)
    Q_PROPERTY(double cursorNormX READ cursorNormX NOTIFY cursorChanged)
    Q_PROPERTY(double cursorNormY READ cursorNormY NOTIFY cursorChanged)
    Q_PROPERTY(QString cursorAction READ cursorAction NOTIFY cursorChanged)
    Q_PROPERTY(int rippleCounter READ rippleCounter NOTIFY rippleTriggered)
    Q_PROPERTY(double rippleNormX READ rippleNormX NOTIFY rippleTriggered)
    Q_PROPERTY(double rippleNormY READ rippleNormY NOTIFY rippleTriggered)

    Q_PROPERTY(QVariantList annotations READ annotations NOTIFY annotationsChanged)

    Q_PROPERTY(bool guideActive READ guideActive NOTIFY guideChanged)
    Q_PROPERTY(QString guideGoal READ guideGoal NOTIFY guideChanged)
    Q_PROPERTY(QString guideSummary READ guideSummary NOTIFY guideChanged)
    Q_PROPERTY(int guideStep READ guideStep NOTIFY guideChanged)
    Q_PROPERTY(bool guideDone READ guideDone NOTIFY guideChanged)
    Q_PROPERTY(bool guideAutoAdvance READ guideAutoAdvance NOTIFY guideChanged)

    Q_PROPERTY(QVariantMap settings READ settings NOTIFY settingsChanged)
    Q_PROPERTY(QVariantMap endpointTestResult READ endpointTestResult NOTIFY endpointTestResultChanged)

    Q_PROPERTY(bool hasConfirmation READ hasConfirmation NOTIFY confirmationChanged)
    Q_PROPERTY(QString confirmationId READ confirmationId NOTIFY confirmationChanged)
    Q_PROPERTY(QString confirmationAction READ confirmationAction NOTIFY confirmationChanged)
    Q_PROPERTY(QString confirmationIntent READ confirmationIntent NOTIFY confirmationChanged)
    Q_PROPERTY(QString confirmationReason READ confirmationReason NOTIFY confirmationChanged)
    Q_PROPERTY(QString confirmationCategory READ confirmationCategory NOTIFY confirmationChanged)

public:
    explicit HudController(IpcClient *ipc, Theme *theme = nullptr, QObject *parent = nullptr);

    void registerWindows(QQuickWindow *overlayWindow, QQuickWindow *pillWindow);
    void registerSettingsWindow(QQuickWindow *settingsWindow);

    bool connected() const;
    bool pillVisible() const { return m_pillVisible; }
    bool minimized() const { return m_layout.minimized(); }
    QString dockEdge() const { return m_layout.dockEdge(); }
    int openX() const { return m_layout.openX(); }
    int openY() const { return m_layout.openY(); }
    int edgeOffset() const { return m_layout.edgeOffset(); }
    bool dragging() const { return m_layout.dragging(); }
    QString tooltipText() const { return m_tooltipText; }
    int tooltipX() const { return m_tooltipX; }
    int tooltipY() const { return m_tooltipY; }
    bool cleanCaptureActive() const { return m_cleanCaptureActive; }
    QString state() const { return m_state; }
    QString mode() const { return m_mode; }
    QString modelTier() const { return m_modelTier; }
    QString statusText() const { return m_statusText; }
    QString intentText() const { return m_intentText; }
    QString fallbackNotice() const { return m_fallbackNotice; }

    bool liveActive() const { return m_liveActive; }
    bool micMuted() const { return m_micMuted; }
    double micLevel() const { return m_micLevel; }
    QString liveStatus() const { return m_liveStatus; }
    QString userTranscript() const { return m_userTranscript; }
    QString agentTranscript() const { return m_agentTranscript; }
    bool privacyBlackout() const { return m_privacyBlackout; }

    bool cursorVisible() const { return m_cursorVisible; }
    double cursorNormX() const { return m_cursorNormX; }
    double cursorNormY() const { return m_cursorNormY; }
    QString cursorAction() const { return m_cursorAction; }
    int rippleCounter() const { return m_rippleCounter; }
    double rippleNormX() const { return m_rippleNormX; }
    double rippleNormY() const { return m_rippleNormY; }

    QVariantList annotations() const { return m_annotations; }

    bool guideActive() const { return m_guideActive; }
    QString guideGoal() const { return m_guideGoal; }
    QString guideSummary() const { return m_guideSummary; }
    int guideStep() const { return m_guideStep; }
    bool guideDone() const { return m_guideDone; }
    bool guideAutoAdvance() const { return m_guideAutoAdvance; }

    QVariantMap settings() const { return m_settings; }
    QVariantMap endpointTestResult() const { return m_endpointTestResult; }

    bool hasConfirmation() const { return m_hasConfirmation; }
    QString confirmationId() const { return m_confirmationId; }
    QString confirmationAction() const { return m_confirmationAction; }
    QString confirmationIntent() const { return m_confirmationIntent; }
    QString confirmationReason() const { return m_confirmationReason; }
    QString confirmationCategory() const { return m_confirmationCategory; }

    Q_INVOKABLE void submitPrompt(const QString &text);
    Q_INVOKABLE void toggleMode();
    Q_INVOKABLE void cycleModelTier();
    Q_INVOKABLE void togglePill();
    Q_INVOKABLE void setPillVisible(bool visible);
    Q_INVOKABLE void setMinimized(bool minimized);
    Q_INVOKABLE void toggleMinimized();
    Q_INVOKABLE void updateOpenHeight(int height);
    Q_INVOKABLE void beginDrag(double localX, double localY);
    Q_INVOKABLE void updateDrag(double localX, double localY);
    Q_INVOKABLE bool endDrag();
    Q_INVOKABLE void showTooltip(const QString &text, double anchorLocalX, double anchorLocalY);
    Q_INVOKABLE void hideTooltip();
    Q_INVOKABLE void requestInputFocus();
    Q_INVOKABLE void releaseKeyboardFocus();
    Q_INVOKABLE void approveConfirmation();
    Q_INVOKABLE void denyConfirmation();
    Q_INVOKABLE void emergencyStop();
    Q_INVOKABLE void escapePressed();
    Q_INVOKABLE void clearAnnotations();
    Q_INVOKABLE void guideNextStep();
    Q_INVOKABLE void toggleGuideAutoAdvance();
    Q_INVOKABLE void dismissGuide();
    Q_INVOKABLE void toggleLive();
    Q_INVOKABLE void toggleMic();
    Q_INVOKABLE void openSettings();
    Q_INVOKABLE void closeSettings();
    Q_INVOKABLE void saveSettings(const QVariantMap &patch);
    Q_INVOKABLE void testEndpoint(const QVariantMap &params);

signals:
    void ipcChanged();
    void pillVisibleChanged();
    void layoutChanged();
    void tooltipChanged();
    void cleanCaptureActiveChanged();
    void stateChanged();
    void modeChanged();
    void modelTierChanged();
    void statusChanged();
    void intentChanged();
    void fallbackChanged();
    void liveChanged();
    void cursorChanged();
    void rippleTriggered();
    void annotationsChanged();
    void guideChanged();
    void settingsChanged();
    void endpointTestResultChanged();
    void confirmationChanged();

private:
    void handleNotification(const QString &method, const QJsonObject &params);
    void handleRequest(const QJsonValue &id, const QString &method, const QJsonObject &params);
    void handleResponse(int id, const QJsonValue &result, const QJsonObject &error);
    void applyState(const QJsonObject &params);
    void applyLiveState(const QJsonObject &params);
    void applyAnnotations(const QJsonObject &params);
    void applyGuideState(const QJsonObject &params);
    void applySettings(const QJsonObject &settingsObj);

    IpcClient *m_ipc = nullptr;
    Theme *m_theme = nullptr;
    QPointer<QQuickWindow> m_overlayWindow;
    QPointer<QQuickWindow> m_pillWindow;
    QPointer<QQuickWindow> m_settingsWindow;
    HudLayout m_layout;
    QVariantMap m_settings;
    QVariantMap m_endpointTestResult;
    int m_pendingSettingsReqId = -1;
    int m_pendingTestReqId = -1;

    bool m_pillVisible = true;
    bool m_cleanCaptureActive = false;
    QString m_state = QStringLiteral("IDLE");
    QString m_mode = QStringLiteral("execute");
    QString m_modelTier = QStringLiteral("fast");
    QString m_statusText;
    QString m_intentText;
    QString m_fallbackNotice;

    bool m_liveActive = false;
    bool m_micMuted = false;
    double m_micLevel = 0.0;
    QString m_liveStatus = QStringLiteral("off");
    QString m_userTranscript;
    QString m_agentTranscript;
    bool m_privacyBlackout = false;

    bool m_cursorVisible = false;
    double m_cursorNormX = 500.0;
    double m_cursorNormY = 500.0;
    QString m_cursorAction;
    int m_rippleCounter = 0;
    double m_rippleNormX = 500.0;
    double m_rippleNormY = 500.0;

    QVariantList m_annotations;
    bool m_guideActive = false;
    QString m_guideGoal;
    QString m_guideSummary;
    int m_guideStep = 1;
    bool m_guideDone = false;
    bool m_guideAutoAdvance = false;
    QTimer m_annotationTtlTimer;
    QTimer m_cursorFadeTimer;
    QTimer m_tooltipTimer;
    QString m_pendingTooltipText;
    QString m_tooltipText;
    int m_tooltipX = 0;
    int m_tooltipY = 0;

    bool m_hasConfirmation = false;
    QString m_confirmationId;
    QString m_confirmationAction;
    QString m_confirmationIntent;
    QString m_confirmationReason;
    QString m_confirmationCategory;

    QElapsedTimer m_escapeTimer;
    bool m_escapeArmed = false;
};
