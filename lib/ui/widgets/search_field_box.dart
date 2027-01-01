/// Telegram 胶囊搜索框（移植自 PenguinChat SearchFieldBox）。
library;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';

class SearchFieldBox extends StatefulWidget {
  const SearchFieldBox({
    super.key,
    required this.controller,
    required this.focusNode,
    this.hintText = '搜索',
    this.height = 36,
    this.onSubmitted,
    this.onChanged,
    this.onCleared,
    this.autofocus = false,
  });

  final TextEditingController controller;
  final FocusNode focusNode;
  final String hintText;
  final double height;
  final ValueChanged<String>? onSubmitted;
  final ValueChanged<String>? onChanged;
  final VoidCallback? onCleared;
  final bool autofocus;

  @override
  State<SearchFieldBox> createState() => _SearchFieldBoxState();
}

class _SearchFieldBoxState extends State<SearchFieldBox> {
  Color get _fill => TelegramColors.isDark
      ? Colors.white.withValues(alpha: 0.07)
      : Colors.black.withValues(alpha: 0.05);

  Color get _iconColor => TelegramColors.textPrimary.withValues(alpha: 0.55);

  @override
  Widget build(BuildContext context) => SizedBox(
    height: widget.height,
    child: Stack(
      children: <Widget>[
        Positioned.fill(
          child: DecoratedBox(
            decoration: BoxDecoration(
              color: _fill,
              borderRadius: BorderRadius.circular(20),
            ),
          ),
        ),
        Positioned(
          left: 12,
          top: 0,
          width: 24,
          height: widget.height,
          child: Icon(Icons.search, size: 20, color: _iconColor),
        ),
        Positioned.fill(
          child: Padding(
            padding: const EdgeInsets.only(left: 42, right: 38),
            child: Align(
              alignment: Alignment.centerLeft,
              child: TextField(
                controller: widget.controller,
                focusNode: widget.focusNode,
                autofocus: widget.autofocus,
                onChanged: widget.onChanged,
                onSubmitted: widget.onSubmitted,
                textInputAction: TextInputAction.search,
                cursorColor: TelegramColors.accent,
                cursorWidth: 1.5,
                style: TextStyle(
                  color: TelegramColors.textPrimary,
                  fontSize: 15,
                ),
                decoration: InputDecoration(
                  filled: false,
                  isDense: true,
                  border: InputBorder.none,
                  enabledBorder: InputBorder.none,
                  focusedBorder: InputBorder.none,
                  contentPadding: EdgeInsets.zero,
                  hintText: widget.hintText,
                  hintStyle: TextStyle(
                    color: TelegramColors.textPrimary.withValues(alpha: 0.45),
                    fontSize: 15,
                  ),
                ),
              ),
            ),
          ),
        ),
        Positioned(
          right: 6,
          top: 0,
          width: 28,
          height: widget.height,
          child: ValueListenableBuilder<TextEditingValue>(
            valueListenable: widget.controller,
            builder: (context, value, _) {
              final hasText = value.text.isNotEmpty;
              return IgnorePointer(
                ignoring: !hasText,
                child: AnimatedOpacity(
                  duration: const Duration(milliseconds: 180),
                  opacity: hasText ? 1 : 0,
                  child: IconButton(
                    onPressed: () {
                      widget.controller.clear();
                      widget.focusNode.requestFocus();
                      widget.onCleared?.call();
                    },
                    padding: EdgeInsets.zero,
                    iconSize: 18,
                    icon: Icon(Icons.close, color: _iconColor),
                  ),
                ),
              );
            },
          ),
        ),
      ],
    ),
  );
}
