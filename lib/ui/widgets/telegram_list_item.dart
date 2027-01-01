/// Telegram 设置页、会话列表与联系人列表通用 Cell（移植自 PenguinChat）。
library;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';

/// 对齐 Telegram 蓝色 `BOT` 独立身份徽标。
class TgBotBadge extends StatelessWidget {
  const TgBotBadge({super.key, this.compact = false});

  final bool compact;

  @override
  Widget build(BuildContext context) {
    final accent = TelegramColors.accent;
    return Container(
      padding: EdgeInsets.symmetric(
        horizontal: compact ? 5 : 6,
        vertical: compact ? 1.2 : 2,
      ),
      decoration: BoxDecoration(
        color: accent.withValues(alpha: TelegramColors.isDark ? 0.24 : 0.14),
        borderRadius: BorderRadius.circular(5),
        border: Border.all(
          color: accent.withValues(alpha: 0.35),
          width: 0.7,
        ),
      ),
      child: Text(
        'BOT',
        style: TextStyle(
          fontSize: compact ? 9.5 : 10.5,
          fontWeight: FontWeight.w700,
          letterSpacing: 0.4,
          height: 1.15,
          color: accent,
        ),
      ),
    );
  }
}

class TelegramSectionHeader extends StatelessWidget {
  const TelegramSectionHeader({super.key, required this.text});
  final String text;

  @override
  Widget build(BuildContext context) => Container(
    height: 38,
    padding: const EdgeInsets.only(left: 20, top: 8),
    alignment: Alignment.bottomLeft,
    child: Text(
      text,
      style: TextStyle(
        fontSize: 14,
        fontWeight: FontWeight.bold,
        color: TelegramColors.accent,
      ),
    ),
  );
}

/// 对齐 Telegram `TextInfoPrivacyCell`：分组卡片底部的浅灰说明文字。
class TgSectionFooter extends StatelessWidget {
  const TgSectionFooter({super.key, required this.text});
  final String text;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(20, 7, 20, 4),
    child: Text(
      text,
      style: TextStyle(
        fontSize: 12.5,
        height: 1.4,
        color: TelegramColors.textSecondary,
      ),
    ),
  );
}

class TgIconGradients {
  const TgIconGradients._();

  static const List<Color> blue = <Color>[Color(0xFF1CA5ED), Color(0xFF1488E1)];
  static const List<Color> blueDeep = <Color>[
    Color(0xFF4F85F6),
    Color(0xFF3568E8),
  ];
  static const List<Color> orange = <Color>[
    Color(0xFFF09F1B),
    Color(0xFFE18A11),
  ];
  static const List<Color> green = <Color>[Color(0xFF55CA47), Color(0xFF27B434)];
  static const List<Color> red = <Color>[Color(0xFFF45255), Color(0xFFDF3955)];
  static const List<Color> cyan = <Color>[Color(0xFF32C0CE), Color(0xFF1D9CC6)];
  static const List<Color> purple = <Color>[Color(0xFFC46EF4), Color(0xFF9F55DF)];
  static const List<Color> gray = <Color>[Color(0xFF8699AA), Color(0xFF6E8397)];
}

Widget _rowLabels(
  String title,
  String? subtitle, {
  required TextStyle titleStyle,
  double subtitleSize = 13,
  MainAxisSize mainAxisSize = MainAxisSize.max,
}) => Column(
  mainAxisSize: mainAxisSize,
  mainAxisAlignment: MainAxisAlignment.center,
  crossAxisAlignment: CrossAxisAlignment.start,
  children: [
    Text(title, maxLines: 1, overflow: TextOverflow.ellipsis, style: titleStyle),
    if (subtitle != null) ...[
      const SizedBox(height: 2),
      Text(
        subtitle,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: TextStyle(fontSize: subtitleSize, color: TelegramColors.textSecondary),
      ),
    ],
  ],
);

class TgSettingRow extends StatelessWidget {
  const TgSettingRow({
    super.key,
    required this.icon,
    required this.title,
    this.subtitle,
    this.value,
    this.trailing,
    this.iconGradient,
    this.danger = false,
    this.onTap,
  });

  final IconData icon;
  final String title;
  final String? subtitle;
  final String? value;
  final Widget? trailing;
  final List<Color>? iconGradient;
  final bool danger;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final titleColor = danger
        ? TelegramColors.danger
        : TelegramColors.textPrimary;
    final iconColor = danger ? TelegramColors.danger : TelegramColors.accent;
    return InkWell(
      onTap: onTap,
      child: Container(
        constraints: BoxConstraints(minHeight: subtitle == null ? 50 : 60),
        padding: const EdgeInsets.only(left: 18, right: 18, top: 6, bottom: 6),
        child: Row(
          children: <Widget>[
            Container(
              width: 30,
              height: 30,
              decoration: BoxDecoration(
                borderRadius: BorderRadius.circular(9),
                color: iconGradient == null
                    ? iconColor.withValues(alpha: 0.15)
                    : null,
                gradient: iconGradient == null
                    ? null
                    : LinearGradient(
                        begin: Alignment.topCenter,
                        end: Alignment.bottomCenter,
                        colors: iconGradient!,
                      ),
              ),
              child: Icon(
                icon,
                size: 19,
                color: iconGradient == null ? iconColor : Colors.white,
              ),
            ),
            const SizedBox(width: 16),
            Expanded(
              child: _rowLabels(
                title,
                subtitle,
                mainAxisSize: MainAxisSize.min,
                titleStyle: TextStyle(fontSize: 16, color: titleColor),
              ),
            ),
            if (trailing != null) ...<Widget>[
              const SizedBox(width: 8),
              trailing!,
            ] else if (value != null) ...<Widget>[
              const SizedBox(width: 8),
              Text(
                value!,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 15, color: TelegramColors.accent),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

class TgUserRow extends StatelessWidget {
  const TgUserRow({
    super.key,
    required this.leading,
    required this.title,
    this.titleWidget,
    this.subtitle,
    this.subtitleColor,
    this.trailing,
    this.onTap,
    this.onLongPress,
    this.compact = false,
  });

  final bool compact;
  final Widget leading;
  final String title;
  final Widget? titleWidget;
  final String? subtitle;
  final Color? subtitleColor;
  final Widget? trailing;
  final VoidCallback? onTap;
  final VoidCallback? onLongPress;

  @override
  Widget build(BuildContext context) => InkWell(
    onTap: onTap,
    onLongPress: onLongPress,
    child: Container(
      height: compact ? 58 : 62,
      padding: const EdgeInsets.only(left: 12, right: 14),
      child: Row(
        children: <Widget>[
          leading,
          const SizedBox(width: 13),
          Expanded(
            child: Column(
              mainAxisAlignment: MainAxisAlignment.center,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                titleWidget ??
                    Text(
                      title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: compact ? 15.5 : 16,
                        fontWeight: FontWeight.w600,
                        color: TelegramColors.textPrimary,
                      ),
                    ),
                if (subtitle != null && subtitle!.isNotEmpty) ...<Widget>[
                  const SizedBox(height: 2),
                  Text(
                    subtitle!,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: compact ? 13 : 14,
                      color: subtitleColor ?? TelegramColors.textSecondary,
                    ),
                  ),
                ],
              ],
            ),
          ),
          if (trailing != null) ...<Widget>[
            const SizedBox(width: 8),
            trailing!,
          ],
        ],
      ),
    ),
  );
}

class TgTextDetailRow extends StatelessWidget {
  const TgTextDetailRow({
    super.key,
    required this.title,
    required this.value,
    this.onTap,
  });

  final String title;
  final String value;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) => InkWell(
    onTap: onTap,
    child: Container(
      constraints: const BoxConstraints(minHeight: 58),
      padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 8),
      child: _rowLabels(
        title,
        value,
        titleStyle: TextStyle(fontSize: 16, color: TelegramColors.textPrimary),
      ),
    ),
  );
}

class TelegramTileGroup extends StatelessWidget {
  const TelegramTileGroup({
    super.key,
    required this.children,
    this.divided = true,
    this.dividerIndent = 64,
    this.dividerEndIndent = 16,
    this.inset = 12,
    this.radius = 14,
  });

  final List<Widget> children;
  final bool divided;
  final double dividerIndent;
  final double dividerEndIndent;
  final double inset;
  final double radius;

  @override
  Widget build(BuildContext context) {
    final rows = <Widget>[];
    for (var i = 0; i < children.length; i++) {
      rows.add(children[i]);
      if (divided && i != children.length - 1) {
        rows.add(
          Divider(
            indent: dividerIndent,
            endIndent: dividerEndIndent,
          ),
        );
      }
    }
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: inset),
      child: Material(
        color: TelegramColors.isDark
            ? TelegramColors.bgHeader
            : TelegramColors.bgSidebar,
        borderRadius: BorderRadius.circular(radius),
        clipBehavior: Clip.antiAlias,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: rows,
        ),
      ),
    );
  }
}

/// Telegram 风格圆角按钮：`primary` 为品牌色实心，次级为低饱和品牌色底。
class TgButton extends StatelessWidget {
  const TgButton({
    super.key,
    required this.label,
    this.icon,
    this.onPressed,
    this.primary = false,
    this.dense = false,
  });

  final String label;
  final IconData? icon;
  final VoidCallback? onPressed;
  final bool primary;
  final bool dense;

  @override
  Widget build(BuildContext context) {
    final enabled = onPressed != null;
    final bg = primary
        ? TelegramColors.accent
        : TelegramColors.accent.withValues(
            alpha: TelegramColors.isDark ? 0.16 : 0.10,
          );
    final fg = primary ? Colors.white : TelegramColors.accent;
    final radius = BorderRadius.circular(9);
    return Opacity(
      opacity: enabled ? 1 : 0.45,
      child: Material(
        color: bg,
        borderRadius: radius,
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onPressed,
          child: Padding(
            padding: EdgeInsets.symmetric(
              horizontal: dense ? 11 : 14,
              vertical: dense ? 7 : 9,
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                if (icon != null) ...<Widget>[
                  Icon(icon, size: dense ? 16 : 18, color: fg),
                  const SizedBox(width: 5),
                ],
                Text(
                  label,
                  style: TextStyle(
                    fontSize: dense ? 13 : 14,
                    fontWeight: FontWeight.w600,
                    color: fg,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// 统一的 Telegram 风格圆角分组卡片容器（供设置页与个人资料页复用）。
class TgCard extends StatelessWidget {
  const TgCard({
    super.key,
    required this.child,
    this.padding = const EdgeInsets.all(14),
    this.inset = 12,
  });

  final Widget child;
  final EdgeInsetsGeometry padding;
  final double inset;

  @override
  Widget build(BuildContext context) => Padding(
        padding: EdgeInsets.symmetric(horizontal: inset),
        child: Container(
          padding: padding,
          decoration: BoxDecoration(
            color: TelegramColors.isDark
                ? TelegramColors.bgHeader
                : TelegramColors.bgSidebar,
            borderRadius: BorderRadius.circular(14),
          ),
          child: child,
        ),
      );
}

List<Widget> tgDialogActions(
  BuildContext dialogContext,
  String confirmLabel, {
  bool enabled = true,
  bool danger = false,
}) => [
  TextButton(
    style: TextButton.styleFrom(
      foregroundColor: TelegramColors.textSecondary,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 9),
    ),
    onPressed: () => Navigator.pop(dialogContext, false),
    child: const Text('取消'),
  ),
  FilledButton(
    style: FilledButton.styleFrom(
      elevation: 0,
      backgroundColor: danger ? TelegramColors.danger : TelegramColors.accent,
      foregroundColor: Colors.white,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 9),
      minimumSize: const Size(0, 36),
    ),
    onPressed: enabled ? () => Navigator.pop(dialogContext, true) : null,
    child: Text(
      confirmLabel,
      style: const TextStyle(fontWeight: FontWeight.w600),
    ),
  ),
];

/// 通用二次确认弹窗（统一圆角按钮与危险态高亮）。
Future<bool> showTgConfirmDialog(
  BuildContext context, {
  required String title,
  required String content,
  String confirmLabel = '确定',
  bool danger = false,
}) async {
  final ok = await showDialog<bool>(
    context: context,
    builder: (dlgCtx) => AlertDialog(
      title: Text(title),
      content: Text(content),
      actions: tgDialogActions(dlgCtx, confirmLabel, danger: danger),
    ),
  );
  return ok == true;
}

/// 通用单输入框确认弹窗（自动管理 controller 生命周期，支持回车确认）。
Future<String?> showTgPromptDialog(
  BuildContext context, {
  required String title,
  required String label,
  String initialText = '',
  String? hintText,
  String confirmLabel = '保存',
  bool obscureText = false,
  TextInputType? keyboardType,
}) async {
  final ctl = TextEditingController(text: initialText);
  try {
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: Text(title),
        content: TextField(
          controller: ctl,
          autofocus: true,
          obscureText: obscureText,
          keyboardType: keyboardType,
          textInputAction: TextInputAction.done,
          onSubmitted: (_) => Navigator.pop(dlgCtx, true),
          decoration: InputDecoration(labelText: label, hintText: hintText),
        ),
        actions: tgDialogActions(dlgCtx, confirmLabel),
      ),
    );
    return ok == true ? ctl.text : null;
  } finally {
    if (obscureText) ctl.clear();
    ctl.dispose();
  }
}

/// 执行异步操作并在异常时自动通过 SnackBar 提示。
Future<bool> runWithErrorSnackBar(
  ScaffoldMessengerState messenger,
  Future<void> Function() action, {
  String? successText,
}) async {
  try {
    await action();
    if (successText != null) {
      messenger.showSnackBar(SnackBar(content: Text(successText)));
    }
    return true;
  } on Object catch (e) {
    messenger.showSnackBar(SnackBar(content: Text('$e')));
    return false;
  }
}

String formatByteSize(int bytes) {
  if (bytes < 1024) return '${bytes}B';
  if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)}KB';
  return '${(bytes / (1024 * 1024)).toStringAsFixed(1)}MB';
}
