/// L4 响应式断点：≥600dp 一律启用 Telegram 双栏分栏（平板 & Windows 桌面）。
library;

class AppBreakpoints {
  const AppBreakpoints._();

  static const double tablet = 600;
  static const double expanded = 840;
  static const double contentMaxWidth = 720;
  static const double bubbleMaxWidth = 520;
  static const double sidebarTabBarReserve = 72;

  static bool isTablet(double width) => width >= tablet;

  static double sidebarWidthFor(double width) =>
      (width * 0.35).clamp(320.0, 440.0);
}
