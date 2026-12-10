//! 위젯·설정창 뒤의 바탕화면을 흐리게 비친다(유리 효과).
//! 위젯은 DWM 바탕 효과(아크릴·SetWindowCompositionAttribute)를 쓰지 않는다. 둘 다 창 영역(둥근 모서리)을
//! 무시해 사각형으로 그려지고, 시스템 아크릴은 비활성 창(위젯은 늘 비활성)에서 단색으로 바뀐다.
//! 대신 창 뒤 흐림 브러시를 칠한 컴포지션 층을 웹뷰 아래에 깔고 둥근 사각형으로 자른다.

use std::sync::atomic::{AtomicBool, Ordering};

/// 흐림 층의 크기(물리 픽셀), 모서리 반지름, 불투명도.
pub struct Shape {
    pub width: u32,
    pub height: u32,
    pub radius: u32,
    pub opacity: f64,
}

/// Windows 설정의 '투명 효과'. 꺼져 있으면 흐림을 쓰지 않는다.
static EFFECTS: AtomicBool = AtomicBool::new(false);

pub fn effects_enabled() -> bool {
    EFFECTS.load(Ordering::SeqCst)
}

const ATTRIBUTE_ON: &str = "document.documentElement.setAttribute('data-backdrop','blur');";
const ATTRIBUTE_OFF: &str = "document.documentElement.removeAttribute('data-backdrop');";

/// 페이지의 `<html data-backdrop="blur">`를 흐림 상태에 맞추는 스크립트.
pub fn page_script(on: bool) -> &'static str {
    if on {
        ATTRIBUTE_ON
    } else {
        ATTRIBUTE_OFF
    }
}

/// 흐림이 켜질 창의 첫 화면부터 속성을 달아 둔다. 문서 요소가 생기기 전에 돌 수 있다.
pub const INIT_SCRIPT: &str = "(function(){var s=function(){document.documentElement.setAttribute('data-backdrop','blur');};if(document.documentElement)s();else document.addEventListener('readystatechange',s,{once:true});})();";

#[cfg(windows)]
mod imp {
    use super::{Shape, EFFECTS};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    use windows::core::{IInspectable, Interface, Ref, Result, BOOL};
    use windows::Foundation::TypedEventHandler;
    use windows::System::DispatcherQueueController;
    use windows::UI::Composition::Desktop::DesktopWindowTarget;
    use windows::UI::Composition::{CompositionRoundedRectangleGeometry, Compositor, SpriteVisual};
    use windows::UI::ViewManagement::UISettings;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DWMWA_USE_HOSTBACKDROPBRUSH, DWMWINDOWATTRIBUTE,
    };
    use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
    };
    use windows_numerics::Vector2;

    struct Layer {
        hwnd: isize,
        target: DesktopWindowTarget,
        visual: SpriteVisual,
        clip: CompositionRoundedRectangleGeometry,
    }

    struct Composition {
        _queue: Option<DispatcherQueueController>,
        compositor: Compositor,
        layers: HashMap<String, Layer>,
    }

    // 컴포지션 객체는 만든 스레드(메인 스레드)에서만 다룬다.
    thread_local! {
        static COMPOSITION: RefCell<Option<Composition>> = const { RefCell::new(None) };
        static SETTINGS: RefCell<Option<UISettings>> = const { RefCell::new(None) };
    }

    fn set_attribute<T>(hwnd: isize, attribute: DWMWINDOWATTRIBUTE, value: &T) -> Result<()> {
        unsafe {
            DwmSetWindowAttribute(
                HWND(hwnd as _),
                attribute,
                value as *const T as _,
                size_of::<T>() as u32,
            )
        }
    }

    /// '투명 효과' 설정을 읽어 두고, 바뀌면 `on_change`를 부른다(다른 스레드에서 불린다).
    /// 메인 스레드에서 한 번 부른다.
    pub fn watch(on_change: impl Fn() + Send + 'static) {
        let result = (|| -> Result<UISettings> {
            let settings = UISettings::new()?;
            EFFECTS.store(settings.AdvancedEffectsEnabled()?, Ordering::SeqCst);
            settings.AdvancedEffectsEnabledChanged(&TypedEventHandler::new(move |sender: Ref<UISettings>, _: Ref<IInspectable>| {
                if let Some(settings) = sender.as_ref() {
                    EFFECTS.store(settings.AdvancedEffectsEnabled()?, Ordering::SeqCst);
                    on_change();
                }
                Ok(())
            }))?;
            Ok(settings)
        })();
        match result {
            Ok(settings) => SETTINGS.with_borrow_mut(|slot| *slot = Some(settings)),
            Err(e) => eprintln!("투명 효과 설정을 읽지 못했습니다: {e}"),
        }
    }

    impl Composition {
        fn new() -> Result<Self> {
            // 컴포지터는 DispatcherQueue가 있는 스레드에서만 만들어진다. 이미 있으면 만들기가 실패해도 된다.
            let options = DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            };
            let queue = unsafe { CreateDispatcherQueueController(options) }.ok();
            Ok(Self { _queue: queue, compositor: Compositor::new()?, layers: HashMap::new() })
        }

        /// 도중에 실패하면 창을 손대기 전 상태로 되돌린다.
        fn layer(&self, hwnd: isize) -> Result<Layer> {
            set_attribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &BOOL(1))?;
            let mut target = None;
            let result = self.attach(hwnd, &mut target);
            if result.is_err() {
                if let Some(target) = target {
                    let _ = target.Close();
                }
                let _ = set_attribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &BOOL(0));
            }
            result
        }

        fn attach(&self, hwnd: isize, target: &mut Option<DesktopWindowTarget>) -> Result<Layer> {
            let interop: ICompositorDesktopInterop = self.compositor.cast()?;
            // 맨 위가 아닌 대상은 창의 웹뷰보다 아래에 그려진다.
            let target = target.insert(unsafe { interop.CreateDesktopWindowTarget(HWND(hwnd as _), false) }?);
            let visual = self.compositor.CreateSpriteVisual()?;
            visual.SetBrush(&self.compositor.CreateHostBackdropBrush()?)?;
            let clip = self.compositor.CreateRoundedRectangleGeometry()?;
            visual.SetClip(&self.compositor.CreateGeometricClipWithGeometry(&clip)?)?;
            target.SetRoot(&visual)?;
            Ok(Layer { hwnd, target: target.clone(), visual, clip })
        }
    }

    impl Layer {
        fn close(self) {
            let _ = self.target.Close();
            let _ = set_attribute(self.hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &BOOL(0));
        }
    }

    fn update(key: &str, hwnd: isize, shape: &Shape) -> Result<()> {
        COMPOSITION.with_borrow_mut(|slot| {
            let composition = match slot {
                Some(composition) => composition,
                None => slot.insert(Composition::new()?),
            };
            // 같은 라벨의 창을 다시 만들었으면 옛 창의 층은 버린다.
            if composition.layers.get(key).is_some_and(|layer| layer.hwnd != hwnd) {
                if let Some(old) = composition.layers.remove(key) {
                    old.close();
                }
            }
            if !composition.layers.contains_key(key) {
                let layer = composition.layer(hwnd)?;
                composition.layers.insert(key.to_string(), layer);
            }
            let layer = &composition.layers[key];
            let size = Vector2 { X: shape.width as f32, Y: shape.height as f32 };
            let radius = shape.radius.min(shape.width.min(shape.height) / 2) as f32;
            layer.visual.SetSize(size)?;
            layer.clip.SetSize(size)?;
            layer.clip.SetCornerRadius(Vector2 { X: radius, Y: radius })?;
            layer.visual.SetOpacity(shape.opacity.clamp(0.0, 1.0) as f32)
        })
    }

    /// 위젯 창 `key`의 흐림 층을 모양에 맞춘다. 실제로 흐림이 깔렸으면 true.
    /// 투명 효과가 꺼져 있거나 실패하면 층을 걷는다. 메인 스레드에서 불러야 한다.
    pub fn set_widget(key: &str, hwnd: isize, shape: &Shape) -> bool {
        if !super::effects_enabled() {
            remove(key);
            return false;
        }
        match update(key, hwnd, shape) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("창 뒤 흐림을 깔지 못했습니다: {e}");
                remove(key);
                false
            }
        }
    }

    /// 위젯 창 `key`의 흐림 층을 걷는다. 메인 스레드에서 불러야 한다.
    pub fn remove(key: &str) {
        COMPOSITION.with_borrow_mut(|slot| {
            if let Some(layer) = slot.as_mut().and_then(|c| c.layers.remove(key)) {
                layer.close();
            }
        });
    }

    /// 제목 표시줄이 있는 창 전체에 시스템 아크릴 바탕을 깐다(Windows 11 22H2 이상). 성공하면 true.
    /// 창이 활성일 때 흐리고, 비활성이거나 투명 효과가 꺼지면 Windows가 단색으로 바꾼다.
    pub fn set_acrylic(hwnd: isize) -> bool {
        set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_TRANSIENTWINDOW)
            .inspect_err(|e| eprintln!("아크릴 바탕을 깔지 못했습니다: {e}"))
            .is_ok()
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Shape;

    pub fn watch(_on_change: impl Fn() + Send + 'static) {}
    pub fn set_widget(_key: &str, _hwnd: isize, _shape: &Shape) -> bool {
        false
    }
    pub fn remove(_key: &str) {}
    pub fn set_acrylic(_hwnd: isize) -> bool {
        false
    }
}

pub use imp::{remove, set_acrylic, set_widget, watch};
