/// Telegram 13 轻量原生动效组件（全部基于 Flutter 内置动画原语）：
/// - [BubbleEntrance]：新消息 250ms 弹性滑入+缩放淡入（仅对新到达/刚发送的消息触发）
/// - [PressableScale]：不抢手势的按压微缩触感反馈
/// - [JumpToLatestButton]：毛玻璃 46dp 跳到底部圆钮 + 未读徽章
library;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';
import 'glass_surface.dart';

/// Telegram `ChatListItemAnimator.DEFAULT_INTERPOLATOR` 等价缓动曲线（起速极快、落定干脆）。
const Cubic kTelegramItemCurve = Cubic(0.199, 0.011, 0.279, 0.910);

class BubbleEntrance extends StatefulWidget {
  const BubbleEntrance({
    super.key,
    required this.child,
    required this.animate,
    this.alignment = Alignment.center,
    this.slideBegin = const Offset(0, 0.06),
    this.scaleBegin = 0.9,
  });

  final Widget child;
  final bool animate;
  final Alignment alignment;
  final Offset slideBegin;
  final double scaleBegin;

  @override
  State<BubbleEntrance> createState() => _BubbleEntranceState();
}

class _BubbleEntranceState extends State<BubbleEntrance>
    with SingleTickerProviderStateMixin {
  late final bool _started = widget.animate;
  late final AnimationController _ctrl = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 300),
    value: _started ? 0 : 1,
  );
  late final Animation<double> _motionCurve = CurvedAnimation(
    parent: _ctrl,
    curve: kTelegramItemCurve,
  );
  late final Animation<double> _fadeCurve = CurvedAnimation(
    parent: _ctrl,
    curve: Curves.easeOutCubic,
  );

  @override
  void initState() {
    super.initState();
    if (_started) _ctrl.forward();
  }

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    // 动效启动后必须播完，绝不因下一帧父组件重建传入 animate=false 而中途掐断。
    if (!_started) return widget.child;
    return SizeTransition(
      sizeFactor: _fadeCurve,
      alignment: Alignment.topCenter,
      child: FadeTransition(
        opacity: _fadeCurve,
        child: SlideTransition(
          position: Tween<Offset>(
            begin: widget.slideBegin,
            end: Offset.zero,
          ).animate(_motionCurve),
          child: ScaleTransition(
            scale: Tween<double>(begin: widget.scaleBegin, end: 1.0).animate(
              _motionCurve,
            ),
            alignment: widget.alignment,
            child: widget.child,
          ),
        ),
      ),
    );
  }
}

/// 按下轻微缩放触感（用 Listener 旁听指针，不与 InkWell / GestureDetector 抢手势）。
class PressableScale extends StatefulWidget {
  const PressableScale({
    super.key,
    required this.child,
    this.scale = 0.97,
    this.enabled = true,
  });

  final Widget child;
  final double scale;
  final bool enabled;

  @override
  State<PressableScale> createState() => _PressableScaleState();
}

class _PressableScaleState extends State<PressableScale> {
  bool _down = false;

  void _set(bool v) {
    if (!widget.enabled || _down == v) return;
    setState(() => _down = v);
  }

  @override
  Widget build(BuildContext context) => Listener(
    onPointerDown: (_) => _set(true),
    onPointerUp: (_) => _set(false),
    onPointerCancel: (_) => _set(false),
    child: AnimatedScale(
      scale: _down && widget.enabled ? widget.scale : 1.0,
      duration: const Duration(milliseconds: 110),
      curve: Curves.easeOut,
      child: widget.child,
    ),
  );
}

/// Telegram 右下角毛玻璃「跳到最新」悬浮圆钮（46dp + 未读计数角标 + 180ms 弹入）。
class JumpToLatestButton extends StatelessWidget {
  const JumpToLatestButton({
    super.key,
    required this.visible,
    required this.unread,
    required this.onTap,
  });

  final bool visible;
  final int unread;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => IgnorePointer(
    ignoring: !visible,
    child: AnimatedOpacity(
      opacity: visible ? 1 : 0,
      duration: const Duration(milliseconds: 180),
      curve: Curves.easeOutCubic,
      child: AnimatedScale(
        scale: visible ? 1 : 0.78,
        duration: const Duration(milliseconds: 180),
        curve: Curves.easeOutCubic,
        child: Stack(
          clipBehavior: Clip.none,
          alignment: Alignment.center,
          children: <Widget>[
            GlassSurface.capsule(
              radius: 23,
              padding: EdgeInsets.zero,
              child: Material(
                color: Colors.transparent,
                child: InkWell(
                  customBorder: const CircleBorder(),
                  onTap: onTap,
                  child: SizedBox(
                    width: 46,
                    height: 46,
                    child: Icon(
                      Icons.keyboard_arrow_down_rounded,
                      size: 26,
                      color: TelegramColors.textSecondary,
                    ),
                  ),
                ),
              ),
            ),
            if (unread > 0)
              Positioned(
                right: -4,
                top: -5,
                child: Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 6,
                    vertical: 2,
                  ),
                  decoration: BoxDecoration(
                    color: TelegramColors.badge,
                    borderRadius: BorderRadius.circular(10),
                    border: Border.all(
                      color: TelegramColors.bgChat,
                      width: 1.8,
                    ),
                  ),
                  child: Text(
                    unread > 99 ? '99+' : '$unread',
                    style: const TextStyle(
                      color: Colors.white,
                      fontSize: 11,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
              ),
          ],
        ),
      ),
    ),
  );
}
