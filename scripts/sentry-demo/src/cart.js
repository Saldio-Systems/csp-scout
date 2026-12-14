export function checkout(cart) {
  return { total: totalPrice(cart) }
}

function totalPrice(cart) {
  if (cart.items.length === 0) {
    throw new TypeError(`Cart is empty: ${cart.items.length} items`)
  }
  return cart.items.reduce((sum, item) => sum + item.price, 0)
}
