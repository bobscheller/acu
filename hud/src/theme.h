#pragma once

#include <QFileSystemWatcher>
#include <QJsonObject>
#include <QObject>
#include <QString>
#include <QTimer>

class Theme : public QObject {
    Q_OBJECT
    Q_PROPERTY(QString presetId READ presetId NOTIFY changed)
    Q_PROPERTY(QString background READ background NOTIFY changed)
    Q_PROPERTY(QString surface READ surface NOTIFY changed)
    Q_PROPERTY(QString surfaceAlt READ surfaceAlt NOTIFY changed)
    Q_PROPERTY(QString surfaceHover READ surfaceHover NOTIFY changed)
    Q_PROPERTY(QString inputBackground READ inputBackground NOTIFY changed)
    Q_PROPERTY(QString border READ border NOTIFY changed)
    Q_PROPERTY(QString borderHover READ borderHover NOTIFY changed)
    Q_PROPERTY(QString foreground READ foreground NOTIFY changed)
    Q_PROPERTY(QString muted READ muted NOTIFY changed)
    Q_PROPERTY(QString accent READ accent NOTIFY changed)
    Q_PROPERTY(QString accentForeground READ accentForeground NOTIFY changed)
    Q_PROPERTY(QString success READ success NOTIFY changed)
    Q_PROPERTY(QString warning READ warning NOTIFY changed)
    Q_PROPERTY(QString danger READ danger NOTIFY changed)
    Q_PROPERTY(QString cursor READ cursor NOTIFY changed)
    Q_PROPERTY(int cornerRadius READ cornerRadius NOTIFY changed)
    Q_PROPERTY(double hudOpacity READ hudOpacity NOTIFY changed)

    // Backward-compatible aliases used by existing QML & tests
    Q_PROPERTY(QString darkBackground READ darkBackground NOTIFY changed)
    Q_PROPERTY(QString lighterBackground READ lighterBackground NOTIFY changed)
    Q_PROPERTY(int radius READ radius NOTIFY changed)

public:
    explicit Theme(
        const QString &currentDirectory = {},
        QObject *parent = nullptr,
        bool enableHyprIpc = true
    );

    QString presetId() const { return m_presetId; }
    QString background() const { return m_background; }
    QString surface() const { return m_surface; }
    QString surfaceAlt() const { return m_surfaceAlt; }
    QString surfaceHover() const { return m_surfaceHover; }
    QString inputBackground() const { return m_inputBackground; }
    QString border() const { return m_border; }
    QString borderHover() const { return m_borderHover; }
    QString foreground() const { return m_foreground; }
    QString muted() const { return m_muted; }
    QString accent() const { return m_accent; }
    QString accentForeground() const;
    QString success() const { return m_success; }
    QString warning() const { return m_warning; }
    QString danger() const { return m_danger; }
    QString cursor() const { return m_cursor; }
    int cornerRadius() const { return m_cornerRadius; }
    double hudOpacity() const { return m_hudOpacity; }

    QString darkBackground() const { return m_surface; }
    QString lighterBackground() const { return m_surfaceAlt; }
    int radius() const { return m_radius; }

    void applySettingsTheme(const QJsonObject &themeObj);

    static QString readColorValue(const QString &tomlText, const QString &key, const QString &fallback);

signals:
    void changed();

private:
    void reload();
    void refreshRounding();
    void applyEffectiveSystemColors();

    QString m_directory;
    bool m_enableHyprIpc = true;
    bool m_useSettingsTheme = false;
    QString m_presetId = QStringLiteral("system_auto");
    QJsonObject m_overrides;

    // Live Omarchy / system colors kept underneath when preset == "system_auto"
    QString m_sysAccent = QStringLiteral("#FFD60A");
    QString m_sysBackground = QStringLiteral("#282828");
    QString m_sysSurface = QStringLiteral("#1E1E1E");
    QString m_sysSurfaceAlt = QStringLiteral("#3C3836");
    QString m_sysForeground = QStringLiteral("#D4BE98");
    QString m_sysMuted = QStringLiteral("#665C54");
    QString m_sysDanger = QStringLiteral("#EA6962");
    QString m_sysWarning = QStringLiteral("#D8A657");
    QString m_sysSuccess = QStringLiteral("#A9B665");

    QString m_background = QStringLiteral("#282828");
    QString m_surface = QStringLiteral("#1E1E1E");
    QString m_surfaceAlt = QStringLiteral("#3C3836");
    QString m_surfaceHover = QStringLiteral("#484441");
    QString m_inputBackground = QStringLiteral("#181818");
    QString m_border = QStringLiteral("#504945");
    QString m_borderHover = QStringLiteral("#665C54");
    QString m_foreground = QStringLiteral("#D4BE98");
    QString m_muted = QStringLiteral("#665C54");
    QString m_accent = QStringLiteral("#FFD60A");
    QString m_accentForegroundOverride;
    QString m_success = QStringLiteral("#A9B665");
    QString m_warning = QStringLiteral("#D8A657");
    QString m_danger = QStringLiteral("#EA6962");
    QString m_cursor = QStringLiteral("#FFD60A");
    int m_cornerRadius = 16;
    int m_radius = 0;
    double m_hudOpacity = 0.96;

    QFileSystemWatcher m_watcher;
    QTimer m_debounce;
    QTimer m_roundingPoll;
};
