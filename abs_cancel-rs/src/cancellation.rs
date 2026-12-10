//! 可取消异步操作（[`TrMayCancel`]）的用法约定与设计意图。
//!
//! # 设计意图
//!
//! 取消令牌是**可选能力**，不是异步 API 的必填参数：
//!
//! - 每个可取消操作返回一个 `{Op}Async` 类型，它实现 [`IntoFuture`]（不可取消路径）
//!   与 [`TrMayCancel`]（可取消路径）；
//! - 调用者需要取消时才 `op_async().may_cancel_with(token).await`；
//!   不关心取消时直接 `op_async().await`（或 `IntoFuture::into_future`）；
//! - 令牌必须一路传到**最底层**的可取消操作（设备的 `read_async` / `write_async`），
//!   由设备在令牌触发时中止等待并报出 `Cancelled` 错误；只在外层 `select` / `ok_or`
//!   竞速、丢弃底层 future，并不等于「把取消传给了底层」。
//!
//! # 正确用法
//!
//! ## 1. 入口不接收令牌，返回可取消类型
//!
//! ```text
//! // 好：入口只接收业务参数
//! fn read_head_async(&mut self) -> ReadHeadAsync<'_, Self>;
//!
//! // 不可取消
//! read_head_async().await?;
//! // 可取消
//! read_head_async().may_cancel_with(token).await?;
//! ```
//!
//! ## 2. 令牌要进入底层可取消操作
//!
//! ```text
//! // 好：令牌交给设备，设备侧取消路径会被真正触发
//! let segm = inner.read_async(&demand).may_cancel_with(token).await;
//!
//! // 好：写侧同理
//! let segm = dst.write_async(&demand).may_cancel_with(token).await;
//! ```
//!
//! ## 3. 取消错误要映射成本地 `Cancelled`
//!
//! 设备取消后通常以自身错误类型返回（标签 `Cancelled`），调用方应识别标签并映射为
//! 本地错误变体，而不是当作普通 IO 错误。例如：
//!
//! ```text
//! match split_some_of_(inner.read_async(&demand).may_cancel_with(token).await) {
//!     Ok(segm) => ...,
//!     Err(err) if err.err_tag() == ReadErrTag::Cancelled => return Err(MyError::Cancelled),
//!     Err(err) => return Err(MyError::Inner(err)),
//! }
//! ```
//!
//! ## 4. 注意生命周期
//!
//! [`TrMayCancel::may_cancel_with`] 要求 `C: 'a`（`'a` 是设备借用的生命周期）。
//! 返回**借用段**的操作要求令牌（以及 `child_token()` 产出的 `ChildToken`）活到该
//! 生命周期；调用者应持有令牌直到操作完成，不要在 `may_cancel_with` 前创建临时
//! 令牌引用。
//!
//! # 错误用法
//!
//! ## 1. 签名强制接收令牌，并返回 `impl Future`
//!
//! ```text
//! // 坏：调用者被迫持有/传入令牌；返回类型也不再携带 TrMayCancel
//! fn write_prefix_async<'f, W, K>(
//!     &'f self,
//!     tx: &'f mut W,
//!     cancel: K,
//! ) -> impl Future<Output = Result<(), Error>>
//! where K: TrCancellationToken;
//! ```
//!
//! 这破坏了 `TrMayCancel` 的「可选」语义：不可取消的调用者也不得不构造一个
//! `NonCancellableToken`，而且 `impl Future` 上不能再调用 `may_cancel_with`。
//! 正确形状是返回 `{Op}Async`，把令牌留给调用者决定。
//!
//! ## 2. 外层 `ok_or` / `select` 竞速
//!
//! ```text
//! // 坏：令牌没有进入设备；取消时只是丢弃底层 future
//! let read_fut = inner.read_async(&demand).into_future();
//! let Ok(res) = read_fut.ok_or(token.cancellation()).await else {
//!     return Err(Error::Cancelled);
//! };
//! ```
//!
//! 这在外层看是「能取消」，但设备侧的取消注册从未发生。对于会登记唤醒者、依赖
//! 令牌中止 IO 的设备（smux、tokio、compio 等），取消信号不会到达底层，可能留下
//! 悬挂的 IO；同时已借出的段/缓冲也没有按设备语义归还。
//!
//! ## 3. 双重竞速
//!
//! ```text
//! // 坏：read_exact_async 内部已经 may_cancel_with，外层又 ok_or 一次
//! read_exact_async(inner, &mut head, token.child_token())
//!     .ok_or(token.cancellation())
//!     .await
//! ```
//!
//! 两套取消路径互相竞争，错误来源难以区分，且外层竞速同样不会把令牌再传给底层。
//!
//! # 已知边界（gen_mcf2）
//!
//! 返回借用段的异步操作在内部调用 `may_cancel_with(token.child_token())` 时，要求
//! `ChildToken: 'f`；而 `gen_mcf2` 生成的 future 类型目前只传播
//! `TyTok__: 'lt_fut__`，不能表达「令牌（及其 `ChildToken`）活到设备借用 `'f`」。
//! 在宏侧通用加严会影响既有调用点（例如 `abs_buff` 的读写包装），因此这类操作
//! 暂时只能在外层做令牌竞速；新增此类 API 时应优先推动宏侧补齐约束，而不是复制
//! 竞速写法。
//!
//! # 检查清单
//!
//! - [ ] 异步入口是否只返回 `{Op}Async`，没有把 `TrCancellationToken` 写进必填参数？
//! - [ ] 是否在**最底层**的 `read_async` / `write_async` 上调用 `may_cancel_with`？
//! - [ ] 取消错误是否按 `Cancelled` 标签映射成本地错误？
//! - [ ] 是否误用了外层 `ok_or` / `select` 竞速，或对已可取消的操作做了双重竞速？
//! - [ ] 令牌 / `ChildToken` 的生命周期是否覆盖返回借用段的生命周期？
//!
//! # Intent (English summary)
//!
//! Cancellation is opt-in: async entry points return `{Op}Async` (implementing
//! `IntoFuture` and `TrMayCancel`) and never require a token. Callers opt in with
//! `may_cancel_with(token)`. The token must be forwarded to the innermost cancellable
//! operation, and device cancellation errors must be mapped to the local `Cancelled`
//! variant. Racing an outer `ok_or(token.cancellation())` against an uncancelled
//! inner future is not a substitute: the device never observes the token.

use core::future::{self, IntoFuture};

/// An instance of [IntoFuture] for an async task that may or may not be
/// cancelled by an optional cancellation token.
///
/// Note: the lifetime here is required by `rustc` when implementing
/// [TrMayCancel] for your type. Along with future release of rustc, the `<'a>`
/// may be removed.
pub trait TrMayCancel<'a>
where
    Self: 'a + IntoFuture<Output = Self::MayCancelOutput>
{
    type MayCancelFuture<'f, C>: IntoFuture<Output = Self::MayCancelOutput>
    where
        'f: 'a,
        Self: 'f,
        C: 'f + TrCancellationToken;

    type MayCancelOutput;

    fn may_cancel_with<C>(
        self,
        cancel: C,
    ) -> Self::MayCancelFuture<'a, C>
    where
        C: 'a + TrCancellationToken;
}


/// A cancellation token can receive cancellation signal. Cloning the token
/// will also clone the receiver of the cancellation signal, and the cost of
/// cloning a cancellation token should be cheap.
pub trait TrCancellationToken
where
    Self: Send + Sync,
{
    type Cancellation: Future;
    type ChildToken: TrCancellationToken + Sized;

    /// Tests whether this token has received cancellation signal or not.
    fn is_cancelled(&self) -> bool;

    /// Tests whether this token will receive cancellation signal or not.
    fn can_be_cancelled(&self) -> bool;

    fn child_token(&self) -> Self::ChildToken;

    /// Creates a future that will become ready when the cancellation signal is
    /// received by this token.
    fn cancellation(self) -> Self::Cancellation;
}

/// 为 `&T` 自动实现 [`TrCancellationToken`]。
///
/// 这让调用方可以直接把已有令牌**以引用**传给可取消操作
/// （`may_cancel_with(&token)`），不必构造 `child_token()`；引用的生命周期
/// 由调用方保证覆盖设备借用。`cancellation()` 需要克隆底层令牌才能返回
/// `T::Cancellation`，因此 `T: Clone` 是前提（令牌的克隆应当是廉价的）。
///
/// # Examples
///
/// ```
/// use abs_cancel::{NonCancellableToken, TrCancellationToken};
///
/// fn assert_token<K: TrCancellationToken>(_: K) {}
///
/// let token = NonCancellableToken::new();
/// assert_token(&token);
/// assert!(!TrCancellationToken::is_cancelled(&&token));
/// ```
impl<T> TrCancellationToken for &T
where
    T: TrCancellationToken + Clone,
{
    type Cancellation = T::Cancellation;
    type ChildToken = T::ChildToken;

    #[inline]
    fn is_cancelled(&self) -> bool {
        T::is_cancelled(*self)
    }

    #[inline]
    fn can_be_cancelled(&self) -> bool {
        T::can_be_cancelled(*self)
    }

    #[inline]
    fn child_token(&self) -> Self::ChildToken {
        T::child_token(*self)
    }

    #[inline]
    fn cancellation(self) -> Self::Cancellation {
        T::cancellation((*self).clone())
    }
}

//-- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ----
// CancelledToken
//-- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ----

/// A token that is already cancelled and will never reset.
#[derive(Clone, Copy, Debug, Default)]
pub struct CancelledToken;

impl CancelledToken {
    #[allow(static_mut_refs)]
    pub fn shared_mut() -> &'static mut CancelledToken {
        static mut SHARED: CancelledToken = CancelledToken::new();
        unsafe { &mut SHARED }
    }

    /// Create an instance of `CancelledToken`
    pub const fn new() -> Self {
        CancelledToken
    }

    /// Always true
    pub const fn is_cancelled(&self) -> bool {
        true
    }
    /// Always false
    pub const fn can_be_cancelled(&self) -> bool {
        false
    }

    pub const fn child_token(&self) -> CancelledToken {
        CancelledToken::new()
    }

    /// Always return a ready future.
    pub fn cancellation(&mut self) -> future::Ready<()> {
        future::ready(())
    }
}

impl TrCancellationToken for CancelledToken {
    type Cancellation = future::Ready<()>;
    type ChildToken = CancelledToken;

    #[inline]
    fn is_cancelled(&self) -> bool {
        CancelledToken::is_cancelled(self)
    }

    #[inline]
    fn can_be_cancelled(&self) -> bool {
        CancelledToken::can_be_cancelled(self)
    }

    #[inline]
    fn child_token(&self) -> Self::ChildToken {
        CancelledToken::child_token(self)
    }

    #[inline]
    fn cancellation(mut self) -> Self::Cancellation {
        CancelledToken::cancellation(&mut self)
    }
}


//-- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ----
// NonCancellableToken
//-- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ----

/// A cancellation token that will never be cancelled, usually used
/// as a dummy for `TrCancellationToken`.
#[derive(Clone, Copy, Debug, Default)]
pub struct NonCancellableToken;

impl NonCancellableToken {
    #[allow(static_mut_refs)]
    pub fn shared_mut() -> &'static mut NonCancellableToken {
        static mut SHARED: NonCancellableToken = NonCancellableToken::new();
        unsafe { &mut SHARED }
    }

    pub const fn new() -> Self {
        NonCancellableToken
    }

    /// Always false
    pub const fn is_cancelled(&self) -> bool {
        false
    }

    /// Always false
    pub const fn can_be_cancelled(&self) -> bool {
        false
    }

    pub const fn child_token(&self) -> NonCancellableToken {
        NonCancellableToken::new()
    }

    /// Always returns a pending future.
    pub fn cancellation(&mut self) -> future::Pending<()> {
        future::pending()
    }
}

impl TrCancellationToken for NonCancellableToken {
    type Cancellation = future::Pending<()>;
    type ChildToken = NonCancellableToken;

    #[inline]
    fn is_cancelled(&self) -> bool {
        NonCancellableToken::is_cancelled(self)
    }

    #[inline]
    fn can_be_cancelled(&self) -> bool {
        NonCancellableToken::can_be_cancelled(self)
    }

    #[inline]
    fn child_token(&self) -> Self::ChildToken {
        NonCancellableToken::child_token(self)
    }

    #[inline]
    fn cancellation(mut self) -> Self::Cancellation {
        NonCancellableToken::cancellation(&mut self)
    }
}

//-- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ----
// impl TrMayCancel for core::future::Ready
//-- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ---- ----

impl<'a, T> TrMayCancel<'a> for core::future::Ready<T>
where
    T: 'a,
{
    type MayCancelFuture<'lt_fut__, TyTok__> = core::future::Ready<T>
    where
        'lt_fut__: 'a,
        Self: 'lt_fut__,
        TyTok__: 'lt_fut__ + TrCancellationToken;

    type MayCancelOutput = T;

    fn may_cancel_with<C>(
        self,
        _tok: C,
    ) -> Self::MayCancelFuture<'a, C>
    where
        C: 'a + TrCancellationToken,
    {
        self
    }
}


#[cfg(test)]
mod tests_ {
    use crate::cancellation::{CancelledToken, NonCancellableToken};

    fn assure_send<T: Send>(t: T) -> T { t }

    fn assure_sync<T: Sync>(t: T) -> T { t }

    #[test]
    fn non_cancellable_token_shared_mut_should_be_send_and_sync() {
        let tok = NonCancellableToken::new();
        let tok = assure_send(tok);
        let _ = assure_sync(tok);
    }

    #[test]
    fn cancelled_token_shared_mut_should_be_send_and_sync() {
        let tok = CancelledToken::new();
        let tok = assure_send(tok);
        let _ = assure_sync(tok);
    }
}
