//! Browse the standard Kit controls on the native host.

use octara_examples::storybook;
use octara_examples_desktop::native;
use octara_host_native::ShellError;

fn main() -> Result<(), ShellError> {
    native::run(storybook::window_options(), storybook::view)
}
