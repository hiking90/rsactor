# Macros

rsActor provides two macros that write the repetitive parts of an actor: the `Actor` implementation of a type that needs no initialization, and one `Message<T>` implementation per handler method.

## Available Macros

### 1. `#[derive(Actor)]` - Actor Derive Macro
Automatically implements the `Actor` trait for structs and enums that don't require complex initialization logic.

### 2. `#[message_handlers]` - Message Handlers Macro
Generates a `Message<T>` implementation for each method marked `#[handler]`, supporting both regular and generic actors.

## When to Use Macros

### Use `#[derive(Actor)]` when:
- Your actor doesn't need complex initialization logic
- The actor can be created directly from its field values
- You want to minimize boilerplate for simple actors
- Error handling can use `std::convert::Infallible` (never fails)
- The actor needs no `on_idle` or `on_stop` of its own, and no mailbox capacity declared on the type

### Use `#[message_handlers]` when:
- You have multiple message types to handle
- You want to avoid manual implementation of the `Message<T>` trait
- You're working with generic actors

## Basic Usage Example

```rust
use rsactor::{Actor, ActorRef, message_handlers, spawn};

// Simple actor using derive macro - no custom initialization needed
#[derive(Actor, Debug)]
struct UserAccount {
    username: String,
    balance: u64,
}

// Define messages
struct Deposit(u64);
struct GetBalance;

// Implement message handlers
#[message_handlers]
impl UserAccount {
    #[handler]
    async fn deposit(&mut self, msg: Deposit, _: &ActorRef<Self>) -> u64 {
        self.balance += msg.0;
        self.balance // Returns new balance
    }

    #[handler]
    async fn get_balance(&mut self, _: GetBalance, _: &ActorRef<Self>) -> u64 {
        self.balance
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Create actor instance directly - no complex initialization
    let account = UserAccount {
        username: "alice".to_string(),
        balance: 100
    };
    let (actor_ref, _) = spawn::<UserAccount>(account);

    let new_balance = actor_ref.ask(Deposit(50)).await?;
    println!("New balance: {}", new_balance); // 150

    Ok(())
}
```

## Key Benefits

- **Reduced Boilerplate**: Automatically generate repetitive code
- **Type Safety**: Compile-time verification of actor implementations
- **The Same Code as a Manual Implementation**: The macros expand to the `impl Actor` and `impl Message<T>` blocks you would otherwise write, and the generated `handle` calls your method directly. As with a manual implementation, each message, its handler's future and the reply of an `ask` are boxed at run time, and the handler is called through dynamic dispatch
- **Easy Maintenance**: Simple to add new message types and actors

## Derive Macro Features

The `#[derive(Actor)]` macro covers actors that are created from a ready value:

<!-- doctest
use rsactor::Actor;
-->

```rust
#[derive(Actor)]
struct SimpleActor {
    name: String,
    value: i32,
}
// Automatically implements Actor trait with:
// - Args = Self (takes the struct instance)
// - Error = std::convert::Infallible (never fails)
// - IdleEvent = ()
// - on_start simply returns the provided instance
```

The generated implementation leaves `on_idle`, `on_stop` and `MAILBOX_CAPACITY` at their defaults. An actor that needs one of them implements `Actor` manually.

For detailed information, see:
- [Message Handlers Macro](macros/unified_macro.md) - Details about `#[message_handlers]` and `#[derive(Actor)]`
