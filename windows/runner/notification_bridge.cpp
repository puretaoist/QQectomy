#include "notification_bridge.h"

#include <flutter/standard_method_codec.h>

#include <cwchar>

#include "resource.h"

namespace {

constexpr UINT kTrayCallbackMessage = WM_APP + 42;
constexpr UINT kTrayIconId = 1001;

std::wstring Utf8ToWide(const std::string& input) {
  if (input.empty()) return L"";
  int needed = MultiByteToWideChar(CP_UTF8, 0, input.c_str(),
                                   static_cast<int>(input.size()), nullptr, 0);
  if (needed <= 0) return L"";
  std::wstring out(static_cast<size_t>(needed), L'\0');
  MultiByteToWideChar(CP_UTF8, 0, input.c_str(),
                      static_cast<int>(input.size()), out.data(), needed);
  return out;
}

void CopyTruncated(wchar_t* dst, size_t capacity, const std::wstring& src) {
  if (capacity == 0) return;
  size_t count = src.size() < capacity - 1 ? src.size() : capacity - 1;
  wmemcpy(dst, src.c_str(), count);
  dst[count] = L'\0';
}

}  // namespace

NotificationBridge::NotificationBridge(HWND hwnd,
                                       flutter::BinaryMessenger* messenger)
    : hwnd_(hwnd) {
  channel_ = std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
      messenger, "com.qqectomy.app/notifications",
      &flutter::StandardMethodCodec::GetInstance());
  channel_->SetMethodCallHandler(
      [this](const flutter::MethodCall<flutter::EncodableValue>& call,
             std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                 result) {
        const auto& method = call.method_name();
        if (method == "requestPermission") {
          result->Success(flutter::EncodableValue(true));
        } else if (method == "consumeInitialConversation") {
          result->Success(flutter::EncodableValue());
        } else if (method == "cancelConversation" || method == "cancelAll") {
          result->Success(flutter::EncodableValue(true));
        } else if (method == "show") {
          std::string title;
          std::string body;
          std::string conversation_id;
          if (const auto* args =
                  std::get_if<flutter::EncodableMap>(call.arguments())) {
            auto read_str = [args](const char* key) -> std::string {
              auto it = args->find(flutter::EncodableValue(key));
              if (it == args->end()) return "";
              if (const auto* s = std::get_if<std::string>(&it->second)) {
                return *s;
              }
              return "";
            };
            title = read_str("title");
            body = read_str("body");
            conversation_id = read_str("conversationId");
          }
          bool ok = Show(Utf8ToWide(title), Utf8ToWide(body), conversation_id);
          result->Success(flutter::EncodableValue(ok));
        } else {
          result->NotImplemented();
        }
      });
}

NotificationBridge::~NotificationBridge() { Dispose(); }

void NotificationBridge::Dispose() {
  RemoveTrayIcon();
  channel_ = nullptr;
}

void NotificationBridge::EnsureTrayIcon() {
  if (tray_icon_added_ || !hwnd_) return;
  ZeroMemory(&tray_icon_data_, sizeof(tray_icon_data_));
  tray_icon_data_.cbSize = sizeof(NOTIFYICONDATAW);
  tray_icon_data_.hWnd = hwnd_;
  tray_icon_data_.uID = kTrayIconId;
  tray_icon_data_.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
  tray_icon_data_.uCallbackMessage = kTrayCallbackMessage;
  tray_icon_data_.hIcon =
      LoadIconW(GetModuleHandleW(nullptr), MAKEINTRESOURCEW(IDI_APP_ICON));
  if (!tray_icon_data_.hIcon) {
    tray_icon_data_.hIcon = LoadIconW(nullptr, IDI_APPLICATION);
  }
  CopyTruncated(tray_icon_data_.szTip,
                sizeof(tray_icon_data_.szTip) / sizeof(wchar_t), L"QQectomy");
  tray_icon_added_ = Shell_NotifyIconW(NIM_ADD, &tray_icon_data_) == TRUE;
}

void NotificationBridge::RemoveTrayIcon() {
  if (!tray_icon_added_) return;
  Shell_NotifyIconW(NIM_DELETE, &tray_icon_data_);
  tray_icon_added_ = false;
}

bool NotificationBridge::Show(const std::wstring& title,
                              const std::wstring& body,
                              const std::string& conversation_id) {
  if (title.empty() && body.empty()) return false;
  EnsureTrayIcon();
  if (!tray_icon_added_) return false;
  last_conversation_id_ = conversation_id;
  tray_icon_data_.uFlags = NIF_INFO | NIF_ICON | NIF_MESSAGE | NIF_TIP;
  tray_icon_data_.dwInfoFlags = NIIF_INFO;
  CopyTruncated(tray_icon_data_.szInfoTitle,
                sizeof(tray_icon_data_.szInfoTitle) / sizeof(wchar_t),
                title.empty() ? L"QQectomy" : title);
  CopyTruncated(tray_icon_data_.szInfo,
                sizeof(tray_icon_data_.szInfo) / sizeof(wchar_t), body);
  return Shell_NotifyIconW(NIM_MODIFY, &tray_icon_data_) == TRUE;
}

std::optional<LRESULT> NotificationBridge::HandleWindowMessage(
    HWND hwnd, UINT message, WPARAM wparam, LPARAM lparam) {
  if (message != kTrayCallbackMessage) {
    return std::nullopt;
  }
  if (lparam == NIN_BALLOONUSERCLICK || lparam == WM_LBUTTONUP) {
    if (IsIconic(hwnd)) {
      ShowWindow(hwnd, SW_RESTORE);
    }
    SetForegroundWindow(hwnd);
    if (lparam == NIN_BALLOONUSERCLICK && channel_ &&
        !last_conversation_id_.empty()) {
      channel_->InvokeMethod(
          "openConversation",
          std::make_unique<flutter::EncodableValue>(last_conversation_id_));
    }
    return 0;
  }
  return std::nullopt;
}
