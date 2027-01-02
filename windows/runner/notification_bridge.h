#ifndef RUNNER_NOTIFICATION_BRIDGE_H_
#define RUNNER_NOTIFICATION_BRIDGE_H_

#include <windows.h>
#include <shellapi.h>

#include <flutter/binary_messenger.h>
#include <flutter/encodable_value.h>
#include <flutter/method_channel.h>

#include <memory>
#include <optional>
#include <string>

// Windows 托盘与气泡通知桥接（对标 Telegram Desktop 独立通知控制器）。
class NotificationBridge {
 public:
  NotificationBridge(HWND hwnd, flutter::BinaryMessenger* messenger);
  ~NotificationBridge();

  NotificationBridge(const NotificationBridge&) = delete;
  NotificationBridge& operator=(const NotificationBridge&) = delete;

  // 处理来自 Win32 消息循环的托盘回调，已消费时返回 LRESULT。
  std::optional<LRESULT> HandleWindowMessage(HWND hwnd,
                                             UINT message,
                                             WPARAM wparam,
                                             LPARAM lparam);

  void Dispose();

 private:
  void EnsureTrayIcon();
  void RemoveTrayIcon();
  bool Show(const std::wstring& title,
            const std::wstring& body,
            const std::string& conversation_id);

  HWND hwnd_;
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> channel_;
  NOTIFYICONDATAW tray_icon_data_{};
  bool tray_icon_added_ = false;
  std::string last_conversation_id_;
};

#endif  // RUNNER_NOTIFICATION_BRIDGE_H_
