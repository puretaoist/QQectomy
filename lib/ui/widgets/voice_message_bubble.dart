/// Telegram 风格语音消息气泡组件（纯表现层，播放状态交由全局 `VoicePlayerController` 统一管控）：
/// - 圆形播放/暂停按钮（带加载圈与图标平滑缩放切换）
/// - 32 条圆角声波柱（支持点击 / 水平拖动实时 seek）
/// - 时长显示 + 全局同步倍速胶囊（1x / 1.5x / 2x）+ 内联时间戳元数据
library;

import 'dart:async';

import 'package:flutter/material.dart';

import '../../features/media/voice_player_controller.dart';
import '../theme/telegram_theme.dart';

export '../../features/media/voice_player_controller.dart'
    show estimateVoiceDuration, formatVoiceDuration, generateVoiceWaveform;

class VoiceMessageContent extends StatefulWidget {
  const VoiceMessageContent({
    super.key,
    required this.pathOrUrl,
    required this.sizeBytes,
    required this.foreground,
    this.outgoing = false,
    this.trailingMeta,
    this.compact = false,
    this.controller,
  });

  final String pathOrUrl;
  final int sizeBytes;
  final Color foreground;
  final bool outgoing;
  final Widget? trailingMeta;
  final bool compact;
  final VoicePlayerController? controller;

  @override
  State<VoiceMessageContent> createState() => _VoiceMessageContentState();
}

class _VoiceMessageContentState extends State<VoiceMessageContent> {
  double? _scrubProgress;
  late List<double> _bars;

  VoicePlayerController get _controller =>
      widget.controller ?? VoicePlayerController.instance;

  @override
  void initState() {
    super.initState();
    _bars = generateVoiceWaveform('${widget.pathOrUrl}:${widget.sizeBytes}');
  }

  @override
  void didUpdateWidget(covariant VoiceMessageContent oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.pathOrUrl != widget.pathOrUrl ||
        oldWidget.sizeBytes != widget.sizeBytes) {
      _scrubProgress = null;
      _bars = generateVoiceWaveform('${widget.pathOrUrl}:${widget.sizeBytes}');
    }
  }

  void _handleScrub(double fraction, {required bool commit}) {
    if (!_controller.isTrackActive(widget.pathOrUrl)) return;
    final clamped = fraction.clamp(0.0, 1.0);
    if (!commit) {
      setState(() => _scrubProgress = clamped);
      return;
    }
    setState(() => _scrubProgress = null);
    unawaited(_controller.seekFraction(widget.pathOrUrl, clamped));
  }

  @override
  Widget build(BuildContext context) {
    final ctrl = _controller;
    return ListenableBuilder(
      listenable: ctrl,
      builder: (context, _) {
        final isDark = TelegramColors.isDark;
        final useLightOnAccent = widget.outgoing && isDark;
        final buttonBg = useLightOnAccent
            ? Colors.white
            : TelegramColors.accent;
        final buttonFg = useLightOnAccent
            ? TelegramColors.bubbleOut
            : Colors.white;
        final playedColor = useLightOnAccent
            ? Colors.white
            : TelegramColors.accent;
        final unplayedColor = widget.foreground.withValues(
          alpha: widget.outgoing ? 0.30 : 0.24,
        );
        final subtleTextColor = widget.foreground.withValues(alpha: 0.72);

        final active = ctrl.isTrackActive(widget.pathOrUrl);
        final playing = ctrl.isTrackPlaying(widget.pathOrUrl);
        final loading = ctrl.isTrackLoading(widget.pathOrUrl);
        final position = ctrl.positionFor(widget.pathOrUrl);
        final total = ctrl.durationFor(
          widget.pathOrUrl,
          sizeBytes: widget.sizeBytes,
        );
        final progress = (active ? _scrubProgress : null) ??
            ctrl.progressFor(widget.pathOrUrl);
        final durationLabel = playing || position > Duration.zero
            ? '${formatVoiceDuration(position)} / ${formatVoiceDuration(total)}'
            : formatVoiceDuration(total);

        final buttonSize = widget.compact ? 38.0 : 42.0;
        final waveWidth = widget.compact ? 176.0 : 216.0;

        return Padding(
          padding: EdgeInsets.only(bottom: widget.compact ? 0 : 2),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.center,
            children: <Widget>[
              Semantics(
                button: true,
                label: playing ? '暂停语音' : '播放语音',
                child: Material(
                  color: buttonBg,
                  shape: const CircleBorder(),
                  child: InkWell(
                    onTap: () => unawaited(ctrl.togglePlay(widget.pathOrUrl)),
                    customBorder: const CircleBorder(),
                    child: SizedBox(
                      width: buttonSize,
                      height: buttonSize,
                      child: Center(
                        child: loading
                            ? SizedBox.square(
                                dimension: 18,
                                child: CircularProgressIndicator(
                                  strokeWidth: 2,
                                  color: buttonFg,
                                ),
                              )
                            : AnimatedSwitcher(
                                duration: const Duration(milliseconds: 140),
                                transitionBuilder: (child, anim) =>
                                    ScaleTransition(scale: anim, child: child),
                                child: Icon(
                                  playing
                                      ? Icons.pause_rounded
                                      : Icons.play_arrow_rounded,
                                  key: ValueKey<bool>(playing),
                                  size: 26,
                                  color: buttonFg,
                                ),
                              ),
                      ),
                    ),
                  ),
                ),
              ),
              const SizedBox(width: 10),
              SizedBox(
                width: waveWidth,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    LayoutBuilder(
                      builder: (ctx, constraints) {
                        final width = constraints.maxWidth;
                        return GestureDetector(
                          behavior: HitTestBehavior.opaque,
                          onTapDown: (d) => _handleScrub(
                            d.localPosition.dx / width,
                            commit: true,
                          ),
                          onHorizontalDragUpdate: (d) => _handleScrub(
                            d.localPosition.dx / width,
                            commit: false,
                          ),
                          onHorizontalDragEnd: (_) {
                            final p = _scrubProgress;
                            if (p != null) _handleScrub(p, commit: true);
                          },
                          onHorizontalDragCancel: () {
                            if (_scrubProgress != null) {
                              setState(() => _scrubProgress = null);
                            }
                          },
                          child: SizedBox(
                            height: 28,
                            width: width,
                            child: CustomPaint(
                              painter: _VoiceWaveformPainter(
                                bars: _bars,
                                progress: progress,
                                playedColor: playedColor,
                                unplayedColor: unplayedColor,
                              ),
                            ),
                          ),
                        );
                      },
                    ),
                    const SizedBox(height: 3),
                    Row(
                      children: <Widget>[
                        Expanded(
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: <Widget>[
                              Flexible(
                                child: Text(
                                  durationLabel,
                                  maxLines: 1,
                                  softWrap: false,
                                  overflow: TextOverflow.fade,
                                  style: TextStyle(
                                    fontSize: 12,
                                    color: subtleTextColor,
                                    fontFeatures: const <FontFeature>[
                                      FontFeature.tabularFigures(),
                                    ],
                                  ),
                                ),
                              ),
                              if (active) ...<Widget>[
                                const SizedBox(width: 6),
                                InkWell(
                                  onTap: ctrl.cycleSpeed,
                                  borderRadius: BorderRadius.circular(8),
                                  child: Container(
                                    padding: const EdgeInsets.symmetric(
                                      horizontal: 5,
                                      vertical: 1,
                                    ),
                                    decoration: BoxDecoration(
                                      color: playedColor.withValues(alpha: 0.16),
                                      borderRadius: BorderRadius.circular(8),
                                    ),
                                    child: Text(
                                      ctrl.speedLabel,
                                      style: TextStyle(
                                        fontSize: 10.5,
                                        fontWeight: FontWeight.w600,
                                        color: playedColor,
                                      ),
                                    ),
                                  ),
                                ),
                              ],
                            ],
                          ),
                        ),
                        if (widget.trailingMeta != null) ...<Widget>[
                          const SizedBox(width: 6),
                          widget.trailingMeta!,
                        ],
                      ],
                    ),
                  ],
                ),
              ),
            ],
          ),
        );
      },
    );
  }
}

class _VoiceWaveformPainter extends CustomPainter {
  const _VoiceWaveformPainter({
    required this.bars,
    required this.progress,
    required this.playedColor,
    required this.unplayedColor,
  });

  final List<double> bars;
  final double progress;
  final Color playedColor;
  final Color unplayedColor;

  @override
  void paint(Canvas canvas, Size size) {
    if (bars.isEmpty) return;
    final barCount = bars.length;
    final slot = size.width / barCount;
    final barWidth = (slot * 0.56).clamp(2.0, 3.2);
    final radius = Radius.circular(barWidth / 2);
    final playedPaint = Paint()..color = playedColor;
    final unplayedPaint = Paint()..color = unplayedColor;
    final splitX = size.width * progress.clamp(0.0, 1.0);
    final centerY = size.height / 2;

    for (var i = 0; i < barCount; i++) {
      final h = (size.height * bars[i]).clamp(3.0, size.height);
      final left = i * slot + (slot - barWidth) / 2;
      final rect = RRect.fromRectAndRadius(
        Rect.fromLTWH(left, centerY - h / 2, barWidth, h),
        radius,
      );
      canvas.drawRRect(
        rect,
        (left + barWidth * 0.5) <= splitX ? playedPaint : unplayedPaint,
      );
    }
  }

  @override
  bool shouldRepaint(covariant _VoiceWaveformPainter oldDelegate) =>
      oldDelegate.progress != progress ||
      oldDelegate.playedColor != playedColor ||
      oldDelegate.unplayedColor != unplayedColor ||
      oldDelegate.bars != bars;
}
