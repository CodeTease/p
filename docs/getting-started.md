# Getting Started with Pavidi

## Installation

Pavidi is designed to be easy to install on any platform. Please refer to the [installation guide](installation.md) for more information.

---

## Hello World

Let's create your first task. Pavidi uses a file named `p.toml` in your project root to define configuration and tasks.

1.  **Create a `p.toml` file:**

    ```toml
    [project]
    name = "hello-pavidi"
    version = "0.1.0"

    [runner.hello]
    cmds = ["echo 'Hello, Pavidi!'"]
    description = "Prints a greeting"
    ```

2.  **Run the task:**

    Open your terminal and run:

    ```bash
    p hello
    ```

    You should see output similar to:

    ```text
    Hello, Pavidi!
    ```

3.  **List available tasks:**

    Run `p --list` (or `p -l`) to see all tasks defined in your project:

    ```bash
    p --list
    ```

---

[**Next step: Configuration**](configuration.md)
