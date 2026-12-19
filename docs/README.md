# The guide

Read the first group in order. After that, go to what you need: each page says what it builds on.

**Start here**

| Page | You learn |
|---|---|
| [Overview](guide/00-overview.md) | the ideas in one place, with pictures |
| [Your first test](guide/01-first-test.md) | to set up a project, write a test and read its failure |
| [Checking values](guide/02-checking-values.md) | `expect` and matchers |

**Tests as YAML**

| Page | You learn |
|---|---|
| [Scenarios](guide/03-scenarios.md) | to write a test's data and expectations as YAML |
| [Scripts](guide/04-scripts.md) | to write its steps as YAML too, and run a folder of files |
| [Typestates](guide/05-typestates.md) | to script a type whose methods change its type |

**The world**

| Page | You learn |
|---|---|
| [The world](guide/06-the-world.md) | to give a program a machine that the test declares |
| [Time](guide/07-time.md) | to move the clock |
| [Async](guide/08-async.md) | to test `async` code |
| [Faults](guide/09-faults.md) | to make a call fail, and then every call |
| [Finding races](guide/10-finding-races.md) | to run threads in many orders and replay the one that fails |
| [Processes](guide/11-processes.md) | to start, stop and kill a second process |
| [Network links](guide/12-network-links.md) | to lose, delay and cut |
| [Devices](guide/13-devices.md) | to test a driver of a GPU or a network card without one |
| [Several machines](guide/14-several-machines.md) | to test programs that talk between machines, each with a clock of its own |
| [Faults between machines](guide/15-faults-between-machines.md) | to kill, cut off, pause and take the power away, and to boot again |

**For a library, and for a team**

| Page | You learn |
|---|---|
| [Your own types](guide/16-your-own-types.md) | what a type needs so that tests can drive it and show it |
| [Testkits](guide/17-testkits.md) | to ship test helpers with a library |
| [Generated tests](guide/18-generated-tests.md) | to let cleantest draw the steps, and compare with a model |
| [Reading failures](guide/19-reading-failures.md) | what each line of a report means |
| [In CI](guide/20-in-ci.md) | a GitHub workflow, skips, and a server's failure at home |

**Reference**

| Page | You learn |
|---|---|
| [Catalogues](guide/21-catalogues.md) | to say which errors your own C functions can give |
| [Contributing](guide/22-contributing.md) | to work on cleantest itself |
